use crate::core::serial::{SerialGuard, SerialMutex};
use crate::sync::Backoff;
use crossbeam_utils::CachePadded;
use std::ptr::NonNull;
use std::sync::OnceLock;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::{cell::Cell, marker::PhantomData, rc::Rc};

const LANES: usize = 64;

struct ReaderLanes {
    counts: [CachePadded<AtomicUsize>; LANES + 1],
    owners: [AtomicUsize; LANES],
}

#[derive(Clone, Copy)]
struct LaneRegistration {
    // Secondary counts live in a heap allocation that stays put even if the
    // coordinator moves. The inline primary must be borrowed afresh.
    secondary: Option<NonNull<AtomicUsize>>,
    owned: bool,
}

impl LaneRegistration {
    const PRIMARY: Self = Self {
        secondary: None,
        owned: true,
    };
}

/// Shared operation pinning without a globally contended reader count.
/// A writer publishes its intent before checking every lane. The sequentially
/// consistent increment/recheck and intent/scan pair ensure either the writer
/// sees the pin or the reader sees intent and retries before touching storage.
pub(crate) struct Coord {
    primary: CachePadded<AtomicUsize>,
    owner: AtomicUsize,
    lanes: OnceLock<Box<ReaderLanes>>,
    lanes_ready: AtomicBool,
    id: usize,
    writing: CachePadded<AtomicBool>,
    writers: SerialMutex,
}
pub(crate) struct Shared<'a> {
    count: &'a AtomicUsize,
    owned: bool,
    _thread: PhantomData<Rc<()>>,
}
pub(crate) struct SharedLane<'a> {
    coord: &'a Coord,
    count: &'a AtomicUsize,
    owned: bool,
    _thread: PhantomData<Rc<()>>,
}
pub(crate) struct Exclusive<'a> {
    coord: &'a Coord,
    _writer: SerialGuard<'a>,
}

impl Coord {
    pub(crate) fn new() -> Self {
        static NEXT: AtomicUsize = AtomicUsize::new(1);
        let id = NEXT.fetch_add(1, Ordering::Relaxed);
        // Never reuse a TLS registration, even after its coordinator dies.
        if id > isize::MAX as usize {
            std::process::abort();
        }
        Self {
            primary: CachePadded::new(AtomicUsize::new(0)),
            owner: AtomicUsize::new(0),
            lanes: OnceLock::new(),
            lanes_ready: AtomicBool::new(false),
            id,
            writing: CachePadded::new(AtomicBool::new(false)),
            writers: SerialMutex::new(),
        }
    }
    #[inline(always)]
    pub(crate) fn shared(&self) -> Shared<'_> {
        self.shared_lane().pin()
    }
    // Registration stays valid for the lifetime of the coordinator. Retaining
    // this handle across a callback holds no pin and gives it no storage access.
    #[inline(always)]
    pub(crate) fn shared_lane(&self) -> SharedLane<'_> {
        thread_local! {
            static LAST: Cell<(usize, LaneRegistration)> =
                const { Cell::new((0, LaneRegistration::PRIMARY)) };
        }
        let lane = LAST.with(|last| {
            let (id, lane) = last.get();
            if id == self.id {
                lane
            } else {
                let lane = self.register();
                last.set((self.id, lane));
                lane
            }
        });
        let count = match lane.secondary {
            None => &*self.primary,
            // The ID identifies this live coordinator and is never reused.
            Some(count) => unsafe { count.as_ref() },
        };
        SharedLane {
            coord: self,
            count,
            owned: lane.owned,
            _thread: PhantomData,
        }
    }
    #[cold]
    fn register(&self) -> LaneRegistration {
        thread_local! {
            static ID: usize = {
                static NEXT: AtomicUsize = AtomicUsize::new(1);
                NEXT.try_update(Ordering::Relaxed, Ordering::Relaxed, |id| id.checked_add(1)).expect("thread identifier overflow")
            };
        }
        let id = ID.with(|id| *id);
        match self
            .owner
            .compare_exchange(0, id, Ordering::Relaxed, Ordering::Relaxed)
        {
            Ok(_) => return LaneRegistration::PRIMARY,
            Err(owner) if owner == id => return LaneRegistration::PRIMARY,
            Err(_) => {}
        }
        let lanes = self.lanes.get_or_init(|| {
            Box::new(ReaderLanes {
                counts: std::array::from_fn(|_| CachePadded::new(AtomicUsize::new(0))),
                owners: std::array::from_fn(|_| AtomicUsize::new(0)),
            })
        });
        // An extra lane is published before its first pin. A writer scanning
        // after setting intent therefore sees the table or makes that pin retry.
        if !self.lanes_ready.load(Ordering::SeqCst) {
            self.lanes_ready.store(true, Ordering::SeqCst);
        }
        for offset in 0..LANES {
            let lane = id.wrapping_add(offset) & (LANES - 1);
            let registered = match lanes.owners[lane].compare_exchange(
                0,
                id,
                Ordering::Relaxed,
                Ordering::Relaxed,
            ) {
                Ok(_) => true,
                Err(owner) => owner == id,
            };
            if registered {
                return LaneRegistration {
                    secondary: Some(NonNull::from(&*lanes.counts[lane])),
                    owned: true,
                };
            }
        }
        // Oversubscription shares one count.
        LaneRegistration {
            secondary: Some(NonNull::from(&*lanes.counts[LANES])),
            owned: false,
        }
    }
    #[inline]
    fn lanes(&self) -> &ReaderLanes {
        self.lanes.get().expect("reader lanes are initialized")
    }
    fn counts(&self) -> impl Iterator<Item = &AtomicUsize> {
        let extra = self
            .lanes_ready
            .load(Ordering::SeqCst)
            .then(|| self.lanes());
        std::iter::once(&*self.primary).chain(
            extra
                .into_iter()
                .flat_map(|lanes| lanes.counts.iter().map(|count| &**count)),
        )
    }
    pub(crate) fn exclusive(&self) -> Exclusive<'_> {
        let writer = self.writers.write_guard();
        self.writing.store(true, Ordering::SeqCst);
        let backoff = Backoff::new();
        for count in self.counts() {
            while count.load(Ordering::SeqCst) != 0 {
                backoff.snooze();
            }
        }
        Exclusive {
            coord: self,
            _writer: writer,
        }
    }
    pub(crate) fn assert_not_exclusive_owner(&self) {
        assert!(
            !self.is_exclusive() || !self.writers.owned_by_current_thread(),
            "reentrant AtomicVec access"
        );
    }

    #[inline]
    pub(crate) fn is_exclusive(&self) -> bool {
        self.writing.load(Ordering::Relaxed)
    }

    pub(crate) fn has_active_pins(&self) -> bool {
        // This observation only skips opportunistic reclamation. Entering
        // exclusivity still requires the full admission protocol.
        self.counts()
            .any(|count| count.load(Ordering::Relaxed) != 0)
    }
    pub(crate) fn try_exclusive(&self) -> Option<Exclusive<'_>> {
        let writer = self.writers.try_write_guard()?;
        self.writing.store(true, Ordering::SeqCst);
        if self.counts().any(|count| count.load(Ordering::SeqCst) != 0) {
            self.writing.store(false, Ordering::Release);
            return None;
        }
        Some(Exclusive {
            coord: self,
            _writer: writer,
        })
    }
}
impl<'a> SharedLane<'a> {
    #[inline(always)]
    pub(crate) fn pin(&self) -> Shared<'a> {
        let pin = self.enter();
        if !self.coord.writing.load(Ordering::SeqCst) {
            return pin;
        }
        self.pin_slow(pin)
    }

    #[inline]
    fn enter(&self) -> Shared<'a> {
        self.count.fetch_add(1, Ordering::SeqCst);
        Shared {
            count: self.count,
            owned: self.owned,
            _thread: PhantomData,
        }
    }

    #[cold]
    fn pin_slow(&self, mut pin: Shared<'a>) -> Shared<'a> {
        let backoff = Backoff::new();
        loop {
            drop(pin);
            assert!(
                !self.coord.writers.owned_by_current_thread(),
                "reentrant AtomicVec access"
            );
            while self.coord.writing.load(Ordering::Acquire) {
                backoff.snooze();
            }
            backoff.snooze();
            pin = self.enter();
            if !self.coord.writing.load(Ordering::SeqCst) {
                return pin;
            }
        }
    }
}
impl Drop for Shared<'_> {
    #[inline]
    fn drop(&mut self) {
        if self.owned {
            self.count
                .store(self.count.load(Ordering::Relaxed) - 1, Ordering::Release);
        } else {
            self.count.fetch_sub(1, Ordering::Release);
        }
    }
}
impl Drop for Exclusive<'_> {
    fn drop(&mut self) {
        self.coord.writing.store(false, Ordering::Release);
    }
}
