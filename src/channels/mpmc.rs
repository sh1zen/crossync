use crossbeam_channel::{Receiver, Sender};
use crossbeam_utils::CachePadded;
use std::collections::VecDeque;
use std::mem;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Condvar, Mutex, MutexGuard, OnceLock, RwLock};

const MAX_IDLE_BUFFER_BYTES: usize = 64 * 1024;
const SEGMENTED_MESSAGE_LIMIT: usize = 1024;

struct State<T> {
    messages: VecDeque<T>,
    closed: bool,
    receivers: usize,
}

struct CompactQueue<T> {
    state: Mutex<State<T>>,
    ready: Condvar,
    // Zero denotes an unbounded channel.
    capacity: usize,
    single_full: AtomicBool,
}

impl<T> CompactQueue<T> {
    fn lock_state(&self) -> MutexGuard<'_, State<T>> {
        self.state.lock().unwrap_or_else(|error| error.into_inner())
    }

    fn pop_message(&self, mut state: MutexGuard<'_, State<T>>) -> Option<T> {
        let message = state.messages.pop_front()?;
        if self.capacity == 1 {
            self.single_full.store(false, Ordering::Release);
        }
        if state.messages.is_empty()
            && state
                .messages
                .capacity()
                .saturating_mul(mem::size_of::<T>())
                > MAX_IDLE_BUFFER_BYTES
        {
            // Return the backing allocation after a burst, outside the lock.
            let empty = mem::take(&mut state.messages);
            drop(state);
            drop(empty);
        }
        Some(message)
    }

    fn send(&self, value: T) -> Result<(), T> {
        // A full observation is sufficient to reject the send. Accepting a
        // value still requires checking capacity and close under the mutex.
        if self.capacity == 1 && self.single_full.load(Ordering::Acquire) {
            return Err(value);
        }
        let mut state = self.lock_state();
        if state.closed || (self.capacity != 0 && state.messages.len() >= self.capacity) {
            return Err(value);
        }

        state.messages.push_back(value);
        if self.capacity == 1 {
            self.single_full.store(true, Ordering::Release);
        }
        let notify = state.receivers != 0;
        drop(state);
        if notify {
            self.ready.notify_one();
        }
        Ok(())
    }

    fn recv(&self) -> Option<T> {
        let mut state = self.lock_state();
        while state.messages.is_empty() && !state.closed {
            // Register under the mutex before atomically unlocking and waiting.
            state.receivers += 1;
            state = self
                .ready
                .wait(state)
                .unwrap_or_else(|error| error.into_inner());
            state.receivers -= 1;
        }
        self.pop_message(state)
    }

    fn close(&self) {
        let mut state = self.lock_state();
        let notify = state.receivers != 0;
        state.closed = true;
        drop(state);
        if notify {
            self.ready.notify_all();
        }
    }
}

enum Segmented<T> {
    Closed,
    Open {
        // One sender is shared by all handles. Readers may send concurrently,
        // and close takes an exclusive guard before disconnecting the sender.
        // Keep writes to the lock off the cache line used by receivers.
        sender: Box<CachePadded<RwLock<Option<Sender<T>>>>>,
        receiver: Receiver<T>,
    },
}

impl<T> Segmented<T> {
    #[cold]
    fn open() -> Self {
        let (sender, receiver) = crossbeam_channel::unbounded();
        Self::Open {
            sender: Box::new(CachePadded::new(RwLock::new(Some(sender)))),
            receiver,
        }
    }
}

enum Inner<T> {
    Compact(CompactQueue<T>),
    // First use publishes endpoints. Closing an unused channel publishes
    // Closed instead, without allocating endpoints or parking a receiver.
    Segmented(OnceLock<Segmented<T>>),
}

/// Multi-producer, multi-consumer channel with shared ownership.
pub struct Mpmc<T> {
    inner: Arc<Inner<T>>,
}

impl<T> Mpmc<T> {
    /// Creates a new **unbounded** MPMC channel
    pub fn new() -> Mpmc<T> {
        Self::bounded(0)
    }

    /// Creates a new **bounded** MPMC channel
    /// If `n == 0`, it behaves as unbounded
    pub fn bounded(n: usize) -> Mpmc<T> {
        let inner =
            if n == 0 && mem::size_of::<T>() < SEGMENTED_MESSAGE_LIMIT && !mem::needs_drop::<T>() {
                Inner::Segmented(OnceLock::new())
            } else {
                // VecDeque keeps bounded construction lazy and avoids allocating
                // a segment of large values for the first message. It also drops
                // every queued value if a destructor unwinds.
                Inner::Compact(CompactQueue {
                    state: Mutex::new(State {
                        messages: VecDeque::new(),
                        closed: false,
                        receivers: 0,
                    }),
                    ready: Condvar::new(),
                    capacity: n,
                    single_full: AtomicBool::new(false),
                })
            };
        Self {
            inner: Arc::new(inner),
        }
    }

    /// Attempts to send a value **without blocking**.
    ///
    /// Returns `Err(value)` if the buffer is full or the channel is closed.
    pub fn send(&self, value: T) -> Result<(), T> {
        match &*self.inner {
            Inner::Compact(queue) => queue.send(value),
            Inner::Segmented(state) => {
                let Segmented::Open { sender, .. } = state.get_or_init(Segmented::open) else {
                    return Err(value);
                };
                let sender = sender.read().unwrap_or_else(|error| error.into_inner());
                match sender.as_ref() {
                    Some(sender) => sender.try_send(value).map_err(|error| error.into_inner()),
                    None => Err(value),
                }
            }
        }
    }

    /// Attempts to receive a value **without blocking**.
    ///
    /// Returns `None` if the buffer is empty.
    pub fn try_recv(&self) -> Option<T> {
        match &*self.inner {
            Inner::Compact(queue) => queue.pop_message(queue.lock_state()),
            Inner::Segmented(state) => match state.get() {
                Some(Segmented::Open { receiver, .. }) => receiver.try_recv().ok(),
                _ => None,
            },
        }
    }

    /// Receives a value, **blocking** until one is available or the channel is closed.
    pub fn recv(&self) -> Option<T> {
        match &*self.inner {
            Inner::Compact(queue) => queue.recv(),
            Inner::Segmented(state) => match state.get_or_init(Segmented::open) {
                Segmented::Open { receiver, .. } => receiver.recv().ok(),
                Segmented::Closed => None,
            },
        }
    }

    /// Closes the channel.
    ///
    /// Any pending or future send attempts will fail,
    /// and all waiting receivers will be woken up.
    pub fn close(&self) {
        match &*self.inner {
            Inner::Compact(queue) => queue.close(),
            Inner::Segmented(state) => {
                if let Segmented::Open { sender, .. } = state.get_or_init(|| Segmented::Closed) {
                    let mut sender = sender.write().unwrap_or_else(|error| error.into_inner());
                    // Disconnect under the guard, including for concurrent
                    // close calls. Receivers can still drain accepted messages.
                    drop(sender.take());
                }
            }
        }
    }
}

impl<T> Clone for Mpmc<T> {
    fn clone(&self) -> Self {
        Self {
            inner: Arc::clone(&self.inner),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::{Inner, Mpmc, Segmented};

    #[test]
    fn close_before_first_use_does_not_create_endpoints() {
        let channel = Mpmc::<usize>::new();
        let Inner::Segmented(state) = &*channel.inner else {
            panic!("unbounded usize channel must be segmented");
        };
        assert_eq!(channel.try_recv(), None);
        assert!(state.get().is_none());
        channel.close();
        assert_eq!(channel.send(7), Err(7));
        assert_eq!(channel.recv(), None);
        assert!(matches!(state.get(), Some(Segmented::Closed)));
    }

    #[test]
    fn large_allocation_is_released_when_channel_drains() {
        let channel = Mpmc::new();
        let Inner::Compact(queue) = &*channel.inner else {
            panic!("large messages must use the compact queue");
        };
        for id in 0..40u8 {
            assert!(channel.send([id; 2_048]).is_ok());
        }
        assert!(queue.lock_state().messages.capacity() >= 40);
        for id in 0..40 {
            assert_eq!(channel.try_recv().unwrap()[0], id);
        }
        assert_eq!(queue.lock_state().messages.capacity(), 0);
        assert!(channel.send([1; 2_048]).is_ok());
        assert_eq!(channel.recv().unwrap()[0], 1);
    }
}
