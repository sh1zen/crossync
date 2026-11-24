use crate::core::futex::{Futex, futex_wait, futex_wake_all};
use std::hint::spin_loop;
use std::sync::atomic::{AtomicU64, AtomicUsize, Ordering};
use std::sync::{Arc, Condvar, Mutex, OnceLock};
use std::thread;

const LOCKED_MODE: u64 = u64::MAX;
const PHASE_SHIFT: u32 = u32::BITS;
const SPIN_LIMIT: usize = 32;
const LARGE_PHASE_SPIN_LIMIT: usize = 128;

struct AtomicPhases {
    // High bits hold the phase, low bits hold the remaining arrivals.
    state: AtomicU64,
    event: Futex,
    sleepers: AtomicUsize,
    spin_limit: usize,
}

impl AtomicPhases {
    fn spin_limit(participants: usize) -> usize {
        if participants <= 4 {
            return SPIN_LIMIT;
        }
        static PARALLELISM: OnceLock<usize> = OnceLock::new();
        let cpus =
            *PARALLELISM.get_or_init(|| thread::available_parallelism().map_or(1, |n| n.get()));
        if participants <= cpus {
            LARGE_PHASE_SPIN_LIMIT
        } else {
            0
        }
    }

    fn arrive<const RELEASE: bool>(&self, bucket: usize) -> bool {
        let mut current = self.state.load(Ordering::Acquire);
        loop {
            if current == LOCKED_MODE {
                return false;
            }
            let remaining = current as u32;
            if !RELEASE && remaining == 0 {
                return true;
            }

            let phase = (current >> PHASE_SHIFT) as u32;
            let advance = RELEASE || remaining == 1;
            let next = if !advance {
                current - 1
            } else if phase == u32::MAX - 1 {
                // The locked state is already initialized for the next
                // generation. Switch before the phase or event can wrap.
                LOCKED_MODE
            } else {
                (u64::from(phase + 1) << PHASE_SHIFT) | bucket as u64
            };

            // The RMW chain carries the writes of every arriving participant.
            match self.state.compare_exchange_weak(
                current,
                next,
                Ordering::SeqCst,
                Ordering::Acquire,
            ) {
                Ok(_) => {
                    if advance {
                        if self.sleepers.load(Ordering::SeqCst) != 0 {
                            self.event.fetch_add(1, Ordering::Release);
                            futex_wake_all(&self.event);
                        }
                    } else {
                        self.wait_for_advance(phase);
                    }
                    return true;
                }
                Err(observed) => current = observed,
            }
        }
    }

    fn wait_for_advance(&self, phase: u32) {
        for _ in 0..self.spin_limit {
            if (self.state.load(Ordering::Acquire) >> PHASE_SHIFT) as u32 != phase {
                return;
            }
            spin_loop();
        }

        // Either the advancing thread sees this registration, or this
        // thread sees the advanced state before sleeping. The event also
        // covers a wake between the state recheck and the OS wait.
        self.sleepers.fetch_add(1, Ordering::SeqCst);
        loop {
            let event = self.event.load(Ordering::Acquire);
            if (self.state.load(Ordering::SeqCst) >> PHASE_SHIFT) as u32 != phase {
                break;
            }
            futex_wait(&self.event, event);
        }
        self.sleepers.fetch_sub(1, Ordering::SeqCst);
    }
}

struct State {
    remaining: usize,
    generation: usize,
    phase_size: usize,
}
struct Inner {
    phases: AtomicPhases,
    state: Mutex<State>,
    cond: Condvar,
    count: AtomicUsize,
    bucket: usize,
    single_participant: bool,
}

impl Inner {
    fn advance(&self, state: &mut State) {
        state.remaining = self.bucket;
        state.phase_size = self.bucket;
        state.generation = state.generation.wrapping_add(1);
        self.count.store(self.bucket, Ordering::Release);
    }
}

/// Cloneable barrier. Each generation releases exactly its required arrivals.
/// Sharing through Arc or borrowed references has the same behavior as cloning.
#[derive(Clone)]
pub struct Barrier {
    inner: Arc<Inner>,
}

impl Barrier {
    pub fn new() -> Self {
        Self::with_capacity(1, 0)
    }

    /// The first phase requires n arrivals; following phases require bucket.
    /// A zero bucket disables the barrier after the first phase. A zero n
    /// creates an already-disabled barrier.
    pub fn with_capacity(n: usize, bucket: usize) -> Self {
        let single_participant = n <= 1 && bucket <= 1;
        let atomic = !single_participant && u32::try_from(n.max(bucket)).is_ok();
        let locked_size = if atomic { bucket } else { n };
        let spin_limit = if atomic {
            AtomicPhases::spin_limit(n.max(bucket))
        } else {
            0
        };
        Self {
            inner: Arc::new(Inner {
                phases: AtomicPhases {
                    state: AtomicU64::new(if atomic { n as u64 } else { LOCKED_MODE }),
                    event: Futex::new(0),
                    sleepers: AtomicUsize::new(0),
                    spin_limit,
                },
                state: Mutex::new(State {
                    remaining: locked_size,
                    generation: 0,
                    phase_size: locked_size,
                }),
                cond: Condvar::new(),
                count: AtomicUsize::new(locked_size),
                bucket,
                single_participant,
            }),
        }
    }

    pub fn count(&self) -> usize {
        let current = self.inner.phases.state.load(Ordering::Acquire);
        if current == LOCKED_MODE {
            self.inner.count.load(Ordering::Acquire)
        } else {
            (current as u32) as usize
        }
    }

    pub fn wait(&self) {
        let inner = &self.inner;
        if inner.single_participant {
            // With no possible waiters, the arrival either preserves a
            // reusable phase or consumes the only arrival of a one-shot phase.
            // The RMW also synchronizes with earlier arrivals and releases.
            inner.count.fetch_and(inner.bucket, Ordering::AcqRel);
            return;
        }
        if inner.phases.arrive::<false>(inner.bucket) {
            return;
        }
        let mut state = inner.state.lock().unwrap_or_else(|e| e.into_inner());
        if state.remaining == 0 {
            return;
        }
        let generation = state.generation;
        state.remaining -= 1;
        inner.count.store(state.remaining, Ordering::Release);
        if state.remaining == 0 {
            inner.advance(&mut state);
            inner.cond.notify_all();
        } else {
            while state.generation == generation {
                state = inner.cond.wait(state).unwrap_or_else(|e| e.into_inner());
            }
        }
    }

    /// Completes the current phase and releases its waiters, even if some of
    /// its required participants have not arrived yet.
    pub fn release(&self) {
        let inner = &self.inner;
        if inner.single_participant {
            inner.count.swap(inner.bucket, Ordering::AcqRel);
        } else if !inner.phases.arrive::<true>(inner.bucket) {
            let mut state = inner.state.lock().unwrap_or_else(|e| e.into_inner());
            let notify = state.remaining != state.phase_size;
            inner.advance(&mut state);
            if notify {
                inner.cond.notify_all();
            }
        }
    }
}
impl Default for Barrier {
    fn default() -> Self {
        Self::new()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::core::scondvar::SCondVar;
    use std::sync::mpsc;
    use std::thread;
    use std::time::Duration;

    #[test]
    fn last_atomic_phase_releases_waiters_and_switches_to_locked_phases() {
        let barrier = Barrier::with_capacity(2, 3);
        let last_phase = u32::MAX - 1;
        barrier.inner.phases.state.store(
            (u64::from(last_phase) << PHASE_SHIFT) | 2,
            Ordering::Relaxed,
        );
        barrier
            .inner
            .phases
            .event
            .store(last_phase, Ordering::Relaxed);

        let worker_barrier = barrier.clone();
        let (done, result) = mpsc::channel();
        let worker = thread::spawn(move || {
            worker_barrier.wait();
            done.send(()).unwrap();
        });
        assert!(SCondVar::wait_until(Duration::from_secs(5), || {
            barrier.inner.phases.sleepers.load(Ordering::Acquire) == 1
        }));
        barrier.wait();
        result.recv_timeout(Duration::from_secs(5)).unwrap();
        worker.join().unwrap();
        assert_eq!(
            barrier.inner.phases.state.load(Ordering::Relaxed),
            LOCKED_MODE
        );
        assert_eq!(barrier.count(), 3);

        thread::scope(|scope| {
            scope.spawn(|| barrier.wait());
            scope.spawn(|| barrier.wait());
            barrier.wait();
        });
        assert_eq!(barrier.count(), 3);
    }

    #[cfg(target_pointer_width = "64")]
    #[test]
    fn large_phase_size_keeps_its_full_count() {
        let count = u32::MAX as usize + 1;
        let barrier = Barrier::with_capacity(count, 1);
        assert_eq!(barrier.count(), count);
        let worker = barrier.clone();
        let worker = thread::spawn(move || worker.wait());
        assert!(SCondVar::wait_until(Duration::from_secs(5), || barrier
            .count()
            == count - 1));
        barrier.release();
        worker.join().unwrap();
        barrier.wait();
        assert_eq!(barrier.count(), 1);
    }
}
