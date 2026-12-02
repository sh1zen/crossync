use crate::core::futex::{Futex, futex_wait, futex_wake_all};
use crate::sync::Backoff;
use crossbeam_utils::CachePadded;
use std::cell::UnsafeCell;
use std::mem::MaybeUninit;
use std::panic::{RefUnwindSafe, UnwindSafe};
use std::ptr;
use std::sync::atomic::{AtomicPtr, AtomicUsize, Ordering};

const BLOCK_CAPACITY: usize = 64;
const IDLE: u32 = 0;
const BUSY: u32 = 1;
const WAITING: u32 = 2;
const CLOSED: u32 = 4;

struct Block<T> {
    next: AtomicPtr<Self>,
    published: AtomicUsize,
    values: UnsafeCell<[MaybeUninit<T>; BLOCK_CAPACITY]>,
}

impl<T> Block<T> {
    fn allocate() -> *mut Self {
        Box::into_raw(Box::new(Self {
            next: AtomicPtr::new(ptr::null_mut()),
            published: AtomicUsize::new(0),
            values: UnsafeCell::new([const { MaybeUninit::uninit() }; BLOCK_CAPACITY]),
        }))
    }

    fn slot(&self, index: usize) -> *mut T {
        debug_assert!(index < BLOCK_CAPACITY);
        unsafe { self.values.get().cast::<T>().add(index) }
    }
}

struct End<T> {
    gate: Futex,
    position: UnsafeCell<Position<T>>,
}

struct Position<T> {
    block: *mut Block<T>,
    offset: usize,
}

struct Hold<'a> {
    gate: &'a Futex,
    wake_receivers: bool,
}

impl Drop for Hold<'_> {
    #[inline]
    fn drop(&mut self) {
        self.gate.store(IDLE, Ordering::Release);
        if self.wake_receivers {
            futex_wake_all(self.gate);
        }
    }
}

impl<T> End<T> {
    fn new(block: *mut Block<T>) -> Self {
        Self {
            gate: Futex::new(IDLE),
            position: UnsafeCell::new(Position { block, offset: 0 }),
        }
    }

    #[inline]
    fn enter(&self) -> Option<Hold<'_>> {
        match self
            .gate
            .compare_exchange(IDLE, BUSY, Ordering::Acquire, Ordering::Relaxed)
        {
            Ok(_) => Some(Hold {
                gate: &self.gate,
                wake_receivers: false,
            }),
            Err(state) => self.enter_slow(state),
        }
    }

    #[cold]
    fn enter_slow(&self, mut state: u32) -> Option<Hold<'_>> {
        let backoff = Backoff::short();
        loop {
            match state {
                CLOSED => return None,
                BUSY => {
                    backoff.snooze();
                    state = self.gate.load(Ordering::Relaxed);
                }
                _ => match self.gate.compare_exchange_weak(
                    state,
                    BUSY,
                    Ordering::Acquire,
                    Ordering::Relaxed,
                ) {
                    Ok(_) => {
                        return Some(Hold {
                            gate: &self.gate,
                            wake_receivers: state == WAITING,
                        });
                    }
                    Err(current) => state = current,
                },
            }
        }
    }
}

pub(super) struct Queue<T> {
    head: CachePadded<End<T>>,
    tail: CachePadded<End<T>>,
}

// End gates grant exclusive access to cursors. Release/acquire publication
// transfers each initialized slot from the producer end to the consumer end.
unsafe impl<T: Send> Send for Queue<T> {}
unsafe impl<T: Send> Sync for Queue<T> {}
// A panic releases the owned end before another operation can acquire it.
impl<T> UnwindSafe for Queue<T> {}
impl<T> RefUnwindSafe for Queue<T> {}

impl<T> Queue<T> {
    pub(super) fn new() -> Self {
        let first = Block::allocate();
        Self {
            head: CachePadded::new(End::new(first)),
            tail: CachePadded::new(End::new(first)),
        }
    }

    #[inline]
    pub(super) fn send(&self, value: T) -> Result<(), T> {
        let Some(_hold) = self.tail.enter() else {
            return Err(value);
        };
        let tail = unsafe { &mut *self.tail.position.get() };
        if tail.offset == BLOCK_CAPACITY {
            let next = Block::allocate();
            let old = tail.block;
            *tail = Position {
                block: next,
                offset: 0,
            };
            // After this store only the consumer may touch the old block.
            unsafe { (*old).next.store(next, Ordering::Release) };
        }
        let block = unsafe { &*tail.block };
        unsafe { block.slot(tail.offset).write(value) };
        tail.offset += 1;
        block.published.store(tail.offset, Ordering::Release);
        Ok(())
    }

    #[inline]
    pub(super) fn try_recv(&self) -> Option<T> {
        let _hold = self.head.enter().unwrap();
        let head = unsafe { &mut *self.head.position.get() };
        Self::pop_owned(head)
    }

    #[inline]
    fn pop_owned(head: &mut Position<T>) -> Option<T> {
        if head.offset == BLOCK_CAPACITY {
            let next = unsafe { (*head.block).next.load(Ordering::Acquire) };
            if next.is_null() {
                return None;
            }
            let old = head.block;
            *head = Position {
                block: next,
                offset: 0,
            };
            unsafe { drop(Box::from_raw(old)) };
        }
        let block = unsafe { &*head.block };
        if head.offset == block.published.load(Ordering::Acquire) {
            return None;
        }
        let value = unsafe { block.slot(head.offset).read() };
        head.offset += 1;
        Some(value)
    }

    pub(super) fn recv(&self) -> Option<T> {
        {
            let _hold = self.head.enter().unwrap();
            let head = unsafe { &mut *self.head.position.get() };
            for _ in 0..8 {
                if let Some(value) = Self::pop_owned(head) {
                    return Some(value);
                }
                std::hint::spin_loop();
            }
        }
        self.recv_slow()
    }

    #[cold]
    fn recv_slow(&self) -> Option<T> {
        let backoff = Backoff::short();
        loop {
            match self.tail.gate.load(Ordering::Acquire) {
                // A sender accepted before close published before releasing
                // the producer gate. Recheck the queue after observing close.
                CLOSED => return self.try_recv(),
                BUSY => backoff.snooze(),
                state => {
                    if state == IDLE
                        && self
                            .tail
                            .gate
                            .compare_exchange_weak(
                                IDLE,
                                WAITING,
                                Ordering::AcqRel,
                                Ordering::Relaxed,
                            )
                            .is_err()
                    {
                        continue;
                    }
                    if let Some(value) = self.try_recv() {
                        return Some(value);
                    }
                    futex_wait(&self.tail.gate, WAITING);
                }
            }
            if let Some(value) = self.try_recv() {
                return Some(value);
            }
        }
    }

    pub(super) fn close(&self) {
        let Some(hold) = self.tail.enter() else {
            return;
        };
        let wake_receivers = hold.wake_receivers;
        std::mem::forget(hold);
        self.tail.gate.store(CLOSED, Ordering::Release);
        if wake_receivers {
            futex_wake_all(&self.tail.gate);
        }
    }
}

impl<T> Drop for Queue<T> {
    fn drop(&mut self) {
        // Drain owns the remaining prefix if a payload destructor unwinds.
        struct Drain<'a, T>(&'a Queue<T>);
        impl<T> Drop for Drain<'_, T> {
            fn drop(&mut self) {
                while let Some(value) = self.0.try_recv() {
                    drop(value);
                }
                unsafe { drop(Box::from_raw((*self.0.head.position.get()).block)) };
            }
        }
        let remaining = Drain(self);
        while let Some(value) = self.try_recv() {
            drop(value);
        }
        drop(remaining);
    }
}

#[cfg(test)]
mod tests {
    use super::{BLOCK_CAPACITY, Queue, WAITING};
    use std::sync::{Arc, atomic::Ordering, mpsc};
    use std::thread;
    use std::time::{Duration, Instant};

    #[test]
    fn receiver_wakes_across_block_rollover_and_close() {
        let queue = Arc::new(Queue::new());
        for value in 0..BLOCK_CAPACITY {
            queue.send(value).unwrap();
            assert_eq!(queue.try_recv(), Some(value));
        }

        let receiver = Arc::clone(&queue);
        let (done, result) = mpsc::channel();
        let thread = thread::spawn(move || {
            done.send(receiver.recv()).unwrap();
            done.send(receiver.recv()).unwrap();
        });
        let deadline = Instant::now() + Duration::from_secs(5);
        while queue.tail.gate.load(Ordering::Acquire) != WAITING {
            assert!(Instant::now() < deadline);
            thread::yield_now();
        }
        queue.send(BLOCK_CAPACITY).unwrap();
        queue.close();
        assert_eq!(
            result.recv_timeout(Duration::from_secs(5)).unwrap(),
            Some(BLOCK_CAPACITY)
        );
        assert_eq!(result.recv_timeout(Duration::from_secs(5)).unwrap(), None);
        thread.join().unwrap();
    }
}
