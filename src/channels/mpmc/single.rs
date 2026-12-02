use crate::core::futex::{Futex, futex_wait, futex_wake_all};
use crate::sync::Backoff;
use std::cell::UnsafeCell;
use std::marker::PhantomData;
use std::mem::MaybeUninit;
use std::panic::{RefUnwindSafe, UnwindSafe};
use std::sync::atomic::Ordering;

const EMPTY: u32 = 0;
const WRITING: u32 = 1;
const FULL: u32 = 2;
const READING: u32 = 3;
const WAITING: u32 = 4;
const CLOSED: u32 = 8;
const CLOSED_FULL: u32 = CLOSED | FULL;

pub(super) struct SingleQueue<T> {
    state: Futex,
    value: UnsafeCell<MaybeUninit<[usize; 2]>>,
    owns: PhantomData<T>,
}

// Only the owner of WRITING or READING can touch the payload.
unsafe impl<T: Send> Sync for SingleQueue<T> {}
// The slot only moves owned values while in a transitional state.
impl<T> UnwindSafe for SingleQueue<T> {}
impl<T> RefUnwindSafe for SingleQueue<T> {}

impl<T> SingleQueue<T> {
    pub(super) fn new() -> Self {
        assert!(size_of::<T>() <= size_of::<[usize; 2]>());
        assert!(align_of::<T>() <= align_of::<[usize; 2]>());
        Self {
            state: Futex::new(EMPTY),
            value: UnsafeCell::new(MaybeUninit::uninit()),
            owns: PhantomData,
        }
    }

    #[inline]
    pub(super) fn send(&self, value: T) -> Result<(), T> {
        let mut state = self.state.load(Ordering::Relaxed);
        loop {
            if state == READING {
                state = self.wait_for_move(state);
                continue;
            }
            if !matches!(state, EMPTY | WAITING) {
                return Err(value);
            }
            match self.state.compare_exchange_weak(
                state,
                WRITING,
                Ordering::Acquire,
                Ordering::Relaxed,
            ) {
                Ok(_) => {
                    unsafe { self.value.get().cast::<T>().write(value) };
                    self.state.store(FULL, Ordering::Release);
                    if state == WAITING {
                        futex_wake_all(&self.state);
                    }
                    return Ok(());
                }
                Err(current) => state = current,
            }
        }
    }

    #[inline]
    pub(super) fn try_recv(&self) -> Option<T> {
        let mut state = self.state.load(Ordering::Relaxed);
        loop {
            if state == WRITING {
                state = self.wait_for_move(state);
                continue;
            }
            if !matches!(state, FULL | CLOSED_FULL) {
                return None;
            }
            let closed = state & CLOSED;
            match self.state.compare_exchange_weak(
                state,
                READING | closed,
                Ordering::Acquire,
                Ordering::Relaxed,
            ) {
                Ok(_) => {
                    let value = unsafe { self.value.get().cast::<T>().read() };
                    self.state.store(closed, Ordering::Release);
                    return Some(value);
                }
                Err(current) => state = current,
            }
        }
    }

    #[cold]
    fn wait_for_move(&self, active: u32) -> u32 {
        let backoff = Backoff::short();
        loop {
            let state = self.state.load(Ordering::Relaxed);
            if state != active {
                return state;
            }
            backoff.snooze();
        }
    }

    #[inline]
    pub(super) fn recv(&self) -> Option<T> {
        self.try_recv().or_else(|| self.recv_slow())
    }

    #[cold]
    fn recv_slow(&self) -> Option<T> {
        let backoff = Backoff::short();
        for _ in 0..16 {
            let state = self.state.load(Ordering::Relaxed);
            if state & CLOSED != 0 {
                return self.try_recv();
            }
            if state == FULL
                && let Some(value) = self.try_recv()
            {
                return Some(value);
            }
            std::hint::spin_loop();
        }
        loop {
            match self.state.load(Ordering::Relaxed) {
                FULL | CLOSED_FULL => {
                    if let Some(value) = self.try_recv() {
                        return Some(value);
                    }
                }
                state if state & CLOSED != 0 => return None,
                WAITING => futex_wait(&self.state, WAITING),
                EMPTY => {
                    if self
                        .state
                        .compare_exchange_weak(EMPTY, WAITING, Ordering::Relaxed, Ordering::Relaxed)
                        .is_ok()
                    {
                        futex_wait(&self.state, WAITING);
                    }
                }
                _ => backoff.snooze(),
            }
        }
    }

    pub(super) fn close(&self) {
        let backoff = Backoff::short();
        loop {
            let state = self.state.load(Ordering::Relaxed);
            if state & CLOSED != 0 {
                return;
            }
            // Transitioning senders and receivers finish their bounded move
            // before close changes the visible state.
            if matches!(state, WRITING | READING) {
                backoff.snooze();
            } else if self
                .state
                .compare_exchange_weak(
                    state,
                    CLOSED | (state & FULL),
                    Ordering::AcqRel,
                    Ordering::Relaxed,
                )
                .is_ok()
            {
                if state == WAITING {
                    futex_wake_all(&self.state);
                }
                return;
            }
        }
    }
}

impl<T> Drop for SingleQueue<T> {
    fn drop(&mut self) {
        if matches!(*self.state.get_mut(), FULL | CLOSED_FULL) {
            unsafe {
                self.value
                    .get_mut()
                    .as_mut_ptr()
                    .cast::<T>()
                    .drop_in_place()
            };
        }
    }
}

#[cfg(test)]
mod tests {
    use super::{SingleQueue, WAITING};
    use std::sync::{Arc, atomic::Ordering, mpsc};
    use std::thread;
    use std::time::{Duration, Instant};

    #[test]
    fn close_wakes_a_parked_receiver() {
        let queue = Arc::new(SingleQueue::<usize>::new());
        let receiver = Arc::clone(&queue);
        let (done, result) = mpsc::channel();
        let thread = thread::spawn(move || done.send(receiver.recv()).unwrap());
        let deadline = Instant::now() + Duration::from_secs(5);
        while queue.state.load(Ordering::Acquire) != WAITING {
            assert!(Instant::now() < deadline);
            thread::yield_now();
        }
        queue.close();
        assert_eq!(result.recv_timeout(Duration::from_secs(5)).unwrap(), None);
        thread.join().unwrap();
    }
}
