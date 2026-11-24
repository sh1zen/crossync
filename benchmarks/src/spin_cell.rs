use crate::{FAST, Report, concurrent::parallel};
use crossync::atomic::AtomicCell;
use crossync::lock_free::SpinCell;
use crossync::sync::RwLock;
use std::hint::black_box;
use std::ops::{Deref, DerefMut};

pub(crate) trait Lock<T>: Sync {
    fn new(value: T) -> Self;
    fn read(&self) -> impl Deref<Target = T>;
    fn write(&self) -> impl DerefMut<Target = T>;
}

macro_rules! lock_impl {
    ($lock:path, $read:ident, $write:ident $(, $unwrap:ident)?) => {
        impl<T: Send + Sync> Lock<T> for $lock {
            fn new(value: T) -> Self {
                Self::new(value)
            }

            fn read(&self) -> impl Deref<Target = T> {
                self.$read() $(.$unwrap())?
            }

            fn write(&self) -> impl DerefMut<Target = T> {
                self.$write() $(.$unwrap())?
            }
        }
    };
}

lock_impl!(SpinCell<T>, lock_shared, lock_exclusive);
lock_impl!(RwLock<T>, lock_shared, lock_exclusive);
lock_impl!(AtomicCell<T>, get, get_mut);
lock_impl!(spin::RwLock<T>, read, write);
lock_impl!(parking_lot::RwLock<T>, read, write);
lock_impl!(std::sync::RwLock<T>, read, write, unwrap);
lock_impl!(std::sync::Mutex<T>, lock, lock, unwrap);
lock_impl!(parking_lot::Mutex<T>, lock, lock);

#[derive(Clone, Copy)]
pub(crate) struct Workload {
    pub(crate) threads: usize,
    pub(crate) write_every: usize,
    pub(crate) cells: usize,
    pub(crate) disjoint: bool,
}

pub(crate) fn measure<const WORDS: usize, L: Lock<[u64; WORDS]>>(workload: Workload) -> f64 {
    let Workload {
        threads,
        write_every,
        cells,
        disjoint,
    } = workload;
    let locks: Vec<_> = (0..cells).map(|_| L::new([0; WORDS])).collect();
    let iterations = FAST / threads;
    let elapsed = parallel(threads, |worker| {
        let span = if disjoint { cells / threads } else { cells };
        let base = if disjoint { worker * span } else { 0 };
        let mut checksum = 0u64;
        for index in 0..iterations {
            let lock = &locks[base + (index * 17 + worker * 31) % span];
            if write_every != 0 && (index + worker) % write_every == 0 {
                let mut data = lock.write();
                for word in data.iter_mut() {
                    *word += 1;
                }
            } else {
                let data = lock.read();
                checksum = checksum.wrapping_add(data.iter().copied().sum());
            }
        }
        black_box(checksum);
    });
    let writes = if write_every == 0 {
        0
    } else {
        (0..threads)
            .map(|worker| {
                let offset = (write_every - worker % write_every) % write_every;
                iterations.saturating_sub(offset).div_ceil(write_every) as u64
            })
            .sum()
    };
    for word in 0..WORDS {
        assert_eq!(
            locks.iter().map(|lock| lock.read()[word]).sum::<u64>(),
            writes
        );
    }
    elapsed / (threads * iterations) as f64
}

fn workloads<const WORDS: usize>(report: &mut Report, cases: &[(usize, usize, usize)]) {
    let mut component = report.component("SpinCell");
    for &(threads, write_every, cells) in cases {
        let workload = Workload {
            threads,
            write_every,
            cells,
            disjoint: false,
        };
        let accesses = match write_every {
            0 => "reads only".to_owned(),
            1 => "writes only".to_owned(),
            n => format!("1 write per {n} operations"),
        };
        component.measure(
            "read/write matrix",
            &format!(
                "{threads} workers, {accesses}, {cells} cells, {} B payload",
                WORDS * 8
            ),
            &|| measure::<WORDS, SpinCell<_>>(workload),
            &[
                ("std RwLock", &|| {
                    measure::<WORDS, std::sync::RwLock<_>>(workload)
                }),
                ("parking_lot RwLock", &|| {
                    measure::<WORDS, parking_lot::RwLock<_>>(workload)
                }),
                ("spin RwLock", &|| {
                    measure::<WORDS, spin::RwLock<_>>(workload)
                }),
            ],
        );
    }
}

pub(crate) fn run(report: &mut Report) {
    workloads::<1>(
        report,
        &[
            (1, 0, 1),
            (1, 1, 1),
            (2, 0, 1),
            (4, 0, 1),
            (8, 0, 1),
            (16, 0, 1),
            (2, 8, 1),
            (4, 8, 1),
            (8, 2, 1),
            (8, 1, 1),
            (32, 8, 1),
            (1, 0, 4096),
            (4, 8, 4096),
        ],
    );
    workloads::<512>(report, &[(1, 0, 1), (4, 0, 1), (4, 8, 1), (8, 2, 1)]);
}
