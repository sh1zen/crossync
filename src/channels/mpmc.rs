use std::collections::VecDeque;
use std::marker::PhantomData;
use std::mem::{self, MaybeUninit};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Condvar, Mutex, MutexGuard, OnceLock};

mod segmented;
mod single;
use single::SingleQueue;

const MAX_IDLE_BUFFER_BYTES: usize = 64 * 1024;
const SEGMENTED_MESSAGE_LIMIT: usize = 1024;

trait QueueStorage: Default {
    type Message;
    const SINGLE: bool;

    fn len(&self) -> usize;
    fn push(&mut self, value: Self::Message);
    fn pop(&mut self) -> Option<Self::Message>;
    fn take_large_empty_buffer(&mut self) -> Option<Self> {
        None
    }
}

// Keep the one-slot payload in the Arc without making every channel's
// allocation grow with T. The queue mutex owns all access to these bytes.
struct InlineSlot<T> {
    value: MaybeUninit<[usize; 2]>,
    full: bool,
    used: bool,
    message: PhantomData<T>,
}

impl<T> InlineSlot<T> {
    const FITS: bool =
        size_of::<T>() <= size_of::<[usize; 2]>() && align_of::<T>() <= align_of::<[usize; 2]>();
}

impl<T> Default for InlineSlot<T> {
    fn default() -> Self {
        assert!(Self::FITS);
        Self {
            value: MaybeUninit::uninit(),
            full: false,
            used: false,
            message: PhantomData,
        }
    }
}

impl<T> QueueStorage for InlineSlot<T> {
    type Message = T;
    const SINGLE: bool = true;

    fn len(&self) -> usize {
        usize::from(self.full)
    }

    fn push(&mut self, value: T) {
        debug_assert!(!self.full);
        // The layout check guarantees size and alignment. The slot is empty.
        unsafe { self.value.as_mut_ptr().cast::<T>().write(value) };
        self.full = true;
    }

    fn pop(&mut self) -> Option<T> {
        if !mem::replace(&mut self.full, false) {
            return None;
        }
        // A full slot owns exactly one initialized T. Reading moves it out.
        Some(unsafe { self.value.as_ptr().cast::<T>().read() })
    }
}

impl<T> Drop for InlineSlot<T> {
    fn drop(&mut self) {
        if self.full {
            // The slot is uniquely borrowed and still owns the message.
            unsafe { self.value.as_mut_ptr().cast::<T>().drop_in_place() };
        }
    }
}

impl<T> QueueStorage for VecDeque<T> {
    type Message = T;
    const SINGLE: bool = false;

    fn len(&self) -> usize {
        self.len()
    }

    fn push(&mut self, value: T) {
        self.push_back(value);
    }

    fn pop(&mut self) -> Option<T> {
        self.pop_front()
    }

    fn take_large_empty_buffer(&mut self) -> Option<Self> {
        (self.is_empty()
            && self.capacity().saturating_mul(mem::size_of::<T>()) > MAX_IDLE_BUFFER_BYTES)
            .then(|| mem::take(self))
    }
}

struct State<Q> {
    messages: Q,
    closed: bool,
    receivers: usize,
}

struct BlockingQueue<Q> {
    state: Mutex<State<Q>>,
    ready: Condvar,
    // Zero denotes an unbounded channel.
    capacity: usize,
    // A one-slot queue is ready to receive when full or closed.
    single_ready: AtomicBool,
}

impl<Q: QueueStorage> BlockingQueue<Q> {
    fn new(capacity: usize) -> Self {
        Self {
            state: Mutex::new(State {
                messages: Q::default(),
                closed: false,
                receivers: 0,
            }),
            ready: Condvar::new(),
            capacity,
            single_ready: AtomicBool::new(false),
        }
    }

    fn lock_state(&self) -> MutexGuard<'_, State<Q>> {
        self.state.lock().unwrap_or_else(|error| error.into_inner())
    }

    fn pop_message(&self, mut state: MutexGuard<'_, State<Q>>) -> Option<Q::Message> {
        let message = state.messages.pop()?;
        if Q::SINGLE || self.capacity == 1 {
            self.single_ready.store(state.closed, Ordering::Release);
        }
        if let Some(empty) = state.messages.take_large_empty_buffer() {
            // Return the backing allocation after a burst, outside the lock.
            drop(state);
            drop(empty);
        }
        Some(message)
    }

    fn send(&self, value: Q::Message) -> Result<(), Q::Message> {
        // A full or closed observation is sufficient to reject the send.
        // Accepting a value still requires checking under the mutex.
        let single = Q::SINGLE || self.capacity == 1;
        if single && self.single_ready.load(Ordering::Acquire) {
            return Err(value);
        }
        let mut state = self.lock_state();
        if state.closed || (self.capacity != 0 && state.messages.len() >= self.capacity) {
            return Err(value);
        }

        state.messages.push(value);
        if single {
            self.single_ready.store(true, Ordering::Release);
        }
        let notify = state.receivers != 0;
        drop(state);
        if notify {
            self.ready.notify_one();
        }
        Ok(())
    }

    fn recv(&self) -> Option<Q::Message> {
        // Briefly poll an inline slot before taking the mutex and parking.
        // The locked loop below still validates readiness and handles wakes.
        if Q::SINGLE {
            for _ in 0..8 {
                if self.single_ready.load(Ordering::Relaxed) {
                    break;
                }
                std::hint::spin_loop();
            }
        }
        let mut state = self.lock_state();
        while state.messages.len() == 0 && !state.closed {
            state = self.park_receiver(state);
        }
        self.pop_message(state)
    }

    fn park_receiver<'a>(&self, mut state: MutexGuard<'a, State<Q>>) -> MutexGuard<'a, State<Q>> {
        // Register under the mutex before atomically unlocking and waiting.
        state.receivers += 1;
        state = self
            .ready
            .wait(state)
            .unwrap_or_else(|error| error.into_inner());
        state.receivers -= 1;
        state
    }

    fn close(&self) {
        let mut state = self.lock_state();
        let notify = state.receivers != 0;
        state.closed = true;
        if Q::SINGLE || self.capacity == 1 {
            self.single_ready.store(true, Ordering::Release);
        }
        drop(state);
        if notify {
            self.ready.notify_all();
        }
    }
}

enum Segmented<T> {
    Closed,
    Open(Box<segmented::Queue<T>>),
}

impl<T> Segmented<T> {
    #[cold]
    fn open() -> Self {
        Self::open_with(None, None)
    }

    #[cold]
    fn open_with(first: Option<T>, second: Option<T>) -> Self {
        let queue = Box::new(segmented::Queue::new());
        for value in first.into_iter().chain(second) {
            assert!(queue.send(value).is_ok());
        }
        Self::Open(queue)
    }

    #[inline]
    fn send(&self, value: T) -> Result<(), T> {
        match self {
            Self::Open(queue) => queue.send(value),
            Self::Closed => Err(value),
        }
    }

    #[inline]
    fn try_recv(&self) -> Option<T> {
        match self {
            Self::Open(queue) => queue.try_recv(),
            Self::Closed => None,
        }
    }

    #[inline]
    fn recv(&self) -> Option<T> {
        match self {
            Self::Open(queue) => queue.recv(),
            Self::Closed => None,
        }
    }

    #[inline]
    fn close(&self) {
        if let Self::Open(queue) = self {
            queue.close();
        }
    }
}

/// Handles the first small message in the allocation before opening endpoints.
struct InlineFirst<T> {
    first: BlockingQueue<InlineSlot<T>>,
    promoted: OnceLock<Segmented<T>>,
}

impl<T> InlineFirst<T> {
    fn new() -> Self {
        Self {
            first: BlockingQueue::new(1),
            promoted: OnceLock::new(),
        }
    }

    fn send(&self, value: T) -> Result<(), T> {
        if let Some(queue) = self.promoted.get() {
            return queue.send(value);
        }
        self.send_locked(self.first.lock_state(), value)
    }

    fn send_locked(
        &self,
        mut state: MutexGuard<'_, State<InlineSlot<T>>>,
        value: T,
    ) -> Result<(), T> {
        if let Some(queue) = self.promoted.get() {
            drop(state);
            return queue.send(value);
        }
        if state.closed {
            return Err(value);
        }

        let notify = state.receivers != 0;
        if state.messages.used {
            // Move any pending first message before publishing the endpoints.
            // All registered receivers must switch to the same queue.
            let first = state.messages.pop();
            let queue = Segmented::open_with(first, Some(value));
            self.first.single_ready.store(true, Ordering::Release);
            assert!(self.promoted.set(queue).is_ok());
            drop(state);
            if notify {
                self.first.ready.notify_all();
            }
        } else {
            state.messages.push(value);
            state.messages.used = true;
            self.first.single_ready.store(true, Ordering::Release);
            drop(state);
            if notify {
                self.first.ready.notify_one();
            }
        }
        Ok(())
    }

    fn try_recv(&self) -> Option<T> {
        if let Some(queue) = self.promoted.get() {
            return queue.try_recv();
        }
        if !self.first.single_ready.load(Ordering::Acquire) {
            return None;
        }
        let mut state = self.first.lock_state();
        if let Some(queue) = self.promoted.get() {
            drop(state);
            return queue.try_recv();
        }
        self.take_first(&mut state)
    }

    fn recv(&self) -> Option<T> {
        if let Some(queue) = self.promoted.get() {
            return queue.recv();
        }
        let mut state = self.first.lock_state();
        loop {
            if let Some(queue) = self.promoted.get() {
                drop(state);
                return queue.recv();
            }
            if let Some(value) = self.take_first(&mut state) {
                return Some(value);
            }
            if state.closed {
                return None;
            }
            state = self.first.park_receiver(state);
        }
    }

    fn take_first(&self, state: &mut State<InlineSlot<T>>) -> Option<T> {
        let value = state.messages.pop()?;
        self.first.single_ready.store(false, Ordering::Release);
        Some(value)
    }

    fn close(&self) {
        let mut state = self.first.lock_state();
        if let Some(queue) = self.promoted.get() {
            drop(state);
            queue.close();
        } else {
            state.closed = true;
            let notify = state.receivers != 0;
            drop(state);
            if notify {
                self.first.ready.notify_all();
            }
        }
    }
}

enum Inner<T> {
    Single(SingleQueue<T>),
    Compact(BlockingQueue<VecDeque<T>>),
    InlineFirst(InlineFirst<T>),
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
        let inner = if n == 1 && InlineSlot::<T>::FITS {
            Inner::Single(SingleQueue::new())
        } else if n == 0 && mem::size_of::<T>() < SEGMENTED_MESSAGE_LIMIT && !mem::needs_drop::<T>()
        {
            if InlineSlot::<T>::FITS {
                Inner::InlineFirst(InlineFirst::new())
            } else {
                Inner::Segmented(OnceLock::new())
            }
        } else {
            // Keep large payloads out of the channel allocation until a send.
            Inner::Compact(BlockingQueue::new(n))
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
            Inner::Single(queue) => queue.send(value),
            Inner::Compact(queue) => queue.send(value),
            Inner::InlineFirst(queue) => queue.send(value),
            Inner::Segmented(state) => state.get_or_init(Segmented::open).send(value),
        }
    }

    /// Attempts to receive a value **without blocking**.
    ///
    /// Returns `None` if the buffer is empty.
    pub fn try_recv(&self) -> Option<T> {
        match &*self.inner {
            Inner::Single(queue) => queue.try_recv(),
            Inner::Compact(queue) => queue.pop_message(queue.lock_state()),
            Inner::InlineFirst(queue) => queue.try_recv(),
            Inner::Segmented(state) => state.get().and_then(Segmented::try_recv),
        }
    }

    /// Receives a value, **blocking** until one is available or the channel is closed.
    pub fn recv(&self) -> Option<T> {
        match &*self.inner {
            Inner::Single(queue) => queue.recv(),
            Inner::Compact(queue) => queue.recv(),
            Inner::InlineFirst(queue) => queue.recv(),
            Inner::Segmented(state) => state.get_or_init(Segmented::open).recv(),
        }
    }

    /// Closes the channel.
    ///
    /// Any pending or future send attempts will fail,
    /// and all waiting receivers will be woken up.
    pub fn close(&self) {
        match &*self.inner {
            Inner::Single(queue) => queue.close(),
            Inner::Compact(queue) => queue.close(),
            Inner::InlineFirst(queue) => queue.close(),
            Inner::Segmented(state) => state.get_or_init(|| Segmented::Closed).close(),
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
    use super::QueueStorage;
    use super::{Inner, Mpmc, Segmented};
    use std::sync::atomic::Ordering;
    use std::sync::{Arc, mpsc};
    use std::thread;
    use std::time::{Duration, Instant};

    #[test]
    fn one_slot_keeps_ownership_of_an_inline_payload_until_received_or_dropped() {
        let channel = Mpmc::bounded(1);
        assert!(matches!(&*channel.inner, Inner::Single(_)));
        let first = Arc::new(1);
        let second = Arc::new(2);
        assert!(channel.send(Arc::clone(&first)).is_ok());
        assert_eq!(channel.send(Arc::clone(&second)).unwrap_err(), second);
        assert_eq!(Arc::strong_count(&second), 1);
        assert_eq!(channel.try_recv(), Some(Arc::clone(&first)));
        assert_eq!(Arc::strong_count(&first), 1);
        assert!(channel.send(Arc::clone(&second)).is_ok());
        channel.close();
        drop(channel);
        assert_eq!(Arc::strong_count(&second), 1);

        let large = Mpmc::bounded(1);
        assert!(matches!(&*large.inner, Inner::Compact(_)));
        assert!(large.send([3; 64]).is_ok());
        large.close();
        assert_eq!(large.recv(), Some([3; 64]));
        assert_eq!(large.recv(), None);
    }

    #[test]
    fn close_before_first_use_does_not_create_endpoints() {
        let small = Mpmc::<usize>::new();
        let Inner::InlineFirst(inline) = &*small.inner else {
            panic!("unbounded usize channel must start inline");
        };
        assert_eq!(small.try_recv(), None);
        small.close();
        assert_eq!(small.send(7), Err(7));
        assert_eq!(small.recv(), None);
        assert!(inline.promoted.get().is_none());

        let channel = Mpmc::<[u8; 64]>::new();
        let Inner::Segmented(state) = &*channel.inner else {
            panic!("medium unbounded messages must use lazy endpoints");
        };
        assert_eq!(channel.try_recv(), None);
        assert!(state.get().is_none());
        channel.close();
        assert_eq!(channel.send([7; 64]), Err([7; 64]));
        assert_eq!(channel.recv(), None);
        assert!(matches!(state.get(), Some(Segmented::Closed)));
    }

    #[test]
    fn inline_backlog_wakes_parked_receivers_when_it_promotes() {
        let channel = Mpmc::<usize>::new();
        let Inner::InlineFirst(inline) = &*channel.inner else {
            unreachable!();
        };
        let (send, received) = mpsc::channel();
        thread::scope(|scope| {
            for _ in 0..2 {
                let channel = channel.clone();
                let send = send.clone();
                scope.spawn(move || send.send(channel.recv()).unwrap());
            }
            let start = Instant::now();
            let sent = loop {
                let mut state = inline.first.lock_state();
                if state.receivers == 2 {
                    // Keep the first producer's wake pending so both receivers
                    // are still registered when the second send promotes.
                    state.messages.push(11);
                    state.messages.used = true;
                    inline.first.single_ready.store(true, Ordering::Release);
                    break inline.send_locked(state, 22);
                }
                drop(state);
                if start.elapsed() >= Duration::from_secs(5) {
                    channel.close();
                    panic!("receivers did not park");
                }
                thread::yield_now();
            };
            let result = received.recv_timeout(Duration::from_secs(5));
            let other = received.recv_timeout(Duration::from_secs(5));
            channel.close();
            assert_eq!(sent, Ok(()));
            let mut result = [result.unwrap(), other.unwrap()];
            result.sort();
            assert_eq!(result, [Some(11), Some(22)]);
            assert!(inline.promoted.get().is_some());
            assert_eq!(channel.recv(), None);
        });
    }

    #[test]
    fn second_send_opens_endpoints_after_the_first_message_drains() {
        let channel = Mpmc::<usize>::new();
        let Inner::InlineFirst(inline) = &*channel.inner else {
            unreachable!();
        };
        assert_eq!(channel.send(1), Ok(()));
        assert_eq!(channel.try_recv(), Some(1));
        assert!(inline.promoted.get().is_none());
        assert_eq!(channel.send(2), Ok(()));
        assert!(inline.promoted.get().is_some());
        channel.close();
        assert_eq!(channel.recv(), Some(2));
        assert_eq!(channel.recv(), None);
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
