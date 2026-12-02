use crate::{BATCH, FAST, Report, case, watch_guard_mut::release};
use crossync::atomic::AtomicCell;
use crossync::core::scondvar::SCondVar;
use crossync::lock_free::SpinCell;
use crossync::sync::{Barrier, RwLock, WatchGuardMut, WatchGuardRef};
use parking_lot::RwLock as ParkingLock;
use std::any::Any;
use std::hint::black_box;
use std::mem;
use std::sync::{Arc, Barrier as StdBarrier, Condvar, Mutex, RwLock as StdLock};
use std::time::Duration;

pub fn run(report: &mut Report) {
    rwlock(report);
    spin_cell(report);
    guards(report);
    coordination(report);
}

fn rwlock(report: &mut Report) {
    let mut component = report.component("RwLock");
    case!(component, "new", "usize, construct and drop", repeat(FAST),
        || () => |_, i| RwLock::new(i),
        "Arc<std RwLock>", || () => |_, i| Arc::new(StdLock::new(i)),
        "Arc<parking_lot RwLock>", || () => |_, i| Arc::new(ParkingLock::new(i)));
    macro_rules! lock_case {
        ($name:literal, $workload:literal, $own:expr, $std:expr, $parking:expr) => {
            case!(component, $name, $workload, repeat(FAST),
                || RwLock::new(1usize) => $own, "std RwLock", || StdLock::new(1usize) => $std,
                "parking_lot RwLock", || ParkingLock::new(1usize) => $parking);
        };
    }
    lock_case!(
        "lock_exclusive",
        "uncontended write",
        |a, i| *a.lock_exclusive() = i,
        |a, i| *a.write().unwrap() = i,
        |a, i| *a.write() = i
    );
    lock_case!(
        "try_lock",
        "successful write acquisition",
        |a, i| *a.try_lock().unwrap() = i,
        |a, i| *a.try_write().unwrap() = i,
        |a, i| *a.try_write().unwrap() = i
    );
    lock_case!(
        "lock_shared",
        "uncontended read",
        |a, _| *a.lock_shared(),
        |a, _| *a.read().unwrap(),
        |a, _| *a.read()
    );
    lock_case!(
        "try_lock_shared",
        "successful read acquisition",
        |a, _| *a.try_lock_shared().unwrap(),
        |a, _| *a.try_read().unwrap(),
        |a, _| *a.try_read().unwrap()
    );
    case!(component, "Drop::drop", "last handle, usize", batch(BATCH),
        || Some(RwLock::new(1usize)) => |a, _| drop(a.take()),
        "Arc<std RwLock>", || Some(Arc::new(StdLock::new(1usize))) => |a, _| drop(a.take()));
}

fn spin_cell(report: &mut Report) {
    let mut component = report.component("SpinCell");
    case!(component, "new", "usize, construct and drop", repeat(FAST),
        || () => |_, i| SpinCell::new(i), "spin RwLock", || () => |_, i| spin::RwLock::new(i));
    case!(component, "unlock_exclusive", "release preacquired writer", batch(BATCH),
        || {
            let lock = SpinCell::new(1usize);
            mem::forget(lock.lock_exclusive());
            lock
        } => |a, _| unsafe { a.unlock_exclusive() },
        "spin RwLock", || {
            let lock = spin::RwLock::new(1usize);
            mem::forget(lock.write());
            lock
        } => |a, _| unsafe { a.force_write_unlock() });
    case!(component, "unlock_shared", "release preacquired reader", batch(BATCH),
        || {
            let lock = SpinCell::new(1usize);
            mem::forget(lock.lock_shared());
            lock
        } => |a, _| unsafe { a.unlock_shared() },
        "spin RwLock", || {
            let lock = spin::RwLock::new(1usize);
            mem::forget(lock.read());
            lock
        } => |a, _| unsafe { a.force_read_decrement() });
    case!(component, "unlock_all_shared", "release four preacquired readers", batch(BATCH),
    || {
        let lock = SpinCell::new(1usize);
        for _ in 0..4 { mem::forget(lock.lock_shared()); }
        lock
    } => |a, _| unsafe { a.unlock_all_shared() },
    "spin RwLock", || {
        let lock = spin::RwLock::new(1usize);
        for _ in 0..4 { mem::forget(lock.read()); }
        lock
    } => |a, _| {
        for _ in 0..4 { unsafe { a.force_read_decrement(); } }
    });
}

fn guards(report: &mut Report) {
    // Each guard protects a Box<dyn Any> with a usize payload, as required by downcast.
    case!(report.component("WatchGuardRef"), "downcast", "acquire, downcast Box<dyn Any> to usize, release", repeat(FAST),
    || AtomicCell::new(Box::new(1usize) as Box<dyn Any>) => |a, _| {
        let guard = unsafe { WatchGuardRef::downcast::<usize>(a.get()) }.ok().unwrap();
        *guard
    });
    case!(report.component("WatchGuardMut"), "downcast", "acquire, downcast Box<dyn Any> to usize, release", repeat(FAST),
    || AtomicCell::new(Box::new(1usize) as Box<dyn Any>) => |a, i| {
        let mut guard = unsafe { WatchGuardMut::downcast::<usize>(a.get_mut()) }.ok().unwrap();
        *guard = i;
    });
    let cells: Vec<_> = (0..BATCH).map(|_| AtomicCell::new(1usize)).collect();
    let mutexes: Vec<_> = (0..BATCH).map(|_| Mutex::new(1usize)).collect();
    let rwlocks: Vec<_> = (0..BATCH).map(|_| RwLock::new(1usize)).collect();
    let locks: Vec<_> = (0..BATCH).map(|_| StdLock::new(1usize)).collect();
    let mut component = report.component("WatchGuardRef");
    component.measure(
        "Drop::drop",
        "release a preacquired AtomicCell reader, guard buffer retained",
        &|| release(cells.iter().map(AtomicCell::get).collect()),
        &[("std MutexGuard", &|| {
            release(mutexes.iter().map(|lock| lock.lock().unwrap()).collect())
        })],
    );
    component.measure(
        "Drop::drop",
        "release a preacquired RwLock reader, guard buffer retained",
        &|| release(rwlocks.iter().map(RwLock::lock_shared).collect()),
        &[("std RwLockReadGuard", &|| {
            release(locks.iter().map(|lock| lock.read().unwrap()).collect())
        })],
    );
}

fn coordination(report: &mut Report) {
    let mut component = report.component("Barrier");
    case!(component, "new / Default::default", "default one-shot barrier, construct and drop", repeat(FAST),
        || () => |_, _| Barrier::new());
    case!(component, "with_capacity", "four participants per phase, construct and drop", repeat(FAST),
        || () => |_, _| Barrier::with_capacity(4, 4),
        "Arc<std Barrier>", || () => |_, _| Arc::new(StdBarrier::new(4)));
    case!(component, "wait", "one participant, repeated phases", repeat(FAST),
        || Barrier::with_capacity(1, 1) => |a, _| a.wait(),
        "std Barrier", || StdBarrier::new(1) => |a, _| { a.wait(); });
    case!(component, "release", "advance a phase with no waiters", repeat(FAST),
        || Barrier::with_capacity(4, 4) => |a, _| a.release());

    let mut component = report.component("SCondVar");
    case!(component, "new", "construct and drop", repeat(FAST), || () => |_, _| SCondVar::new(),
        "std Condvar", || () => |_, _| Condvar::new(),
        "parking_lot Condvar", || () => |_, _| parking_lot::Condvar::new());
    case!(component, "wait_until", "predicate already true", repeat(FAST),
        || () => |_, i| SCondVar::wait_until(Duration::ZERO, || black_box(i) < FAST));
    case!(component, "wait_for_waiters", "zero timeout, no waiters", repeat(FAST),
        SCondVar::new => |a, _| a.wait_for_waiters(1, Duration::ZERO));
    case!(component, "notify_one", "no waiters", repeat(FAST),
        SCondVar::new => |a, _| a.notify_one(),
        "std Condvar", Condvar::new => |a, _| a.notify_one(),
        "parking_lot Condvar", parking_lot::Condvar::new => |a, _| { a.notify_one(); });
}
