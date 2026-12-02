use super::InnerVec;
use crate::sync::Backoff;
use crossbeam_utils::CachePadded;
use std::alloc::{Layout, alloc, alloc_zeroed, dealloc, handle_alloc_error};
use std::ops::Range;
use std::ptr::{self, NonNull};
use std::sync::OnceLock;
use std::sync::atomic::{AtomicPtr, AtomicU8, AtomicUsize, Ordering};

pub(super) const SLOTS: usize = 32;
const MASK: usize = SLOTS - 1;
const SEALED: usize = 1 << (usize::BITS - 1);
// Leave room for the segmented cursor's sentinel positions and the last
// generation of ring slots. Ring tickets never wrap.
pub(super) const TICKET_LIMIT: usize = SEALED / 4;
const EMPTY: u8 = 0;
const WRITING: u8 = 1;
const FULL: u8 = 2;
const READING: u8 = 3;
const EXPANDING: u8 = 4;
const TICKETS: u8 = 5;

struct Head<T> {
    cursor: AtomicUsize,
    first_slot: NonNull<T>,
    // Ticket admission starts after this byte publishes TICKETS.
    stage: AtomicU8,
}

pub(super) struct Ring<T> {
    head: CachePadded<Head<T>>,
    tail: CachePadded<AtomicUsize>,
    stamps: CachePadded<[AtomicUsize; SLOTS]>,
    values: AtomicPtr<T>,
    pub(super) promoted: OnceLock<*mut InnerVec<T>>,
}

struct Payload<T>(NonNull<T>);

impl<T> Payload<T> {
    fn layout() -> Layout {
        Layout::array::<T>(SLOTS)
            .unwrap()
            .align_to(64)
            .unwrap()
            .pad_to_align()
    }
}

impl<T> Drop for Payload<T> {
    fn drop(&mut self) {
        unsafe { dealloc(self.0.as_ptr().cast(), Self::layout()) };
    }
}

struct Remaining<T> {
    payload: Payload<T>,
    tickets: Range<usize>,
}

impl<T> Remaining<T> {
    fn drop_values(&mut self) {
        if std::mem::needs_drop::<T>() {
            for ticket in self.tickets.by_ref() {
                // Advance before invoking a destructor that can unwind.
                unsafe { self.payload.0.as_ptr().add(ticket & MASK).drop_in_place() };
            }
        }
    }
}

impl<T> Drop for Remaining<T> {
    fn drop(&mut self) {
        self.drop_values();
    }
}

pub(super) enum WriteReservation<'a> {
    Stage(&'a AtomicU8),
    Ticket {
        stamp: &'a AtomicUsize,
        published: usize,
    },
}

impl WriteReservation<'_> {
    #[inline]
    pub(super) fn publish(self) {
        match self {
            Self::Stage(stage) => stage.store(FULL, Ordering::Release),
            Self::Ticket { stamp, published } => stamp.store(published, Ordering::Release),
        }
    }
}

impl<T> Ring<T> {
    pub(super) const ENABLED: bool = cfg!(target_pointer_width = "64")
        && size_of::<T>() != 0
        && size_of::<T>() <= 4_096
        && align_of::<T>() <= 64;

    #[inline]
    pub(super) fn backoff() -> Backoff {
        if size_of::<T>() >= super::LARGE_VALUE_MIN_SIZE {
            // Poll a pending payload copy before the exponential pauses
            // grow long enough to dominate handoff latency.
            Backoff::with_limits(3, 7)
        } else {
            Backoff::new()
        }
    }

    #[inline]
    fn single_backoff() -> Backoff {
        if super::Block::<T>::LARGE_VALUES {
            Self::backoff()
        } else {
            Backoff::short()
        }
    }

    pub(super) fn new() -> Box<Self> {
        debug_assert!(Self::ENABLED);
        let layout = Payload::<T>::layout();
        let values = unsafe {
            if super::Block::<T>::LARGE_VALUES {
                alloc_zeroed(layout)
            } else {
                alloc(layout)
            }
        }
        .cast::<T>();
        if values.is_null() {
            handle_alloc_error(layout);
        }
        Box::new(Self {
            head: CachePadded::new(Head {
                cursor: AtomicUsize::new(0),
                first_slot: unsafe { NonNull::new_unchecked(values) },
                stage: AtomicU8::new(EMPTY),
            }),
            tail: CachePadded::new(AtomicUsize::new(0)),
            stamps: CachePadded::new(std::array::from_fn(AtomicUsize::new)),
            values: AtomicPtr::new(values),
            promoted: OnceLock::new(),
        })
    }

    #[inline]
    pub(super) fn snapshot(&self) -> Range<usize> {
        match self.head.stage.load(Ordering::Acquire) {
            FULL | EXPANDING => return 0..1,
            TICKETS => {}
            _ => return 0..0,
        }
        let head = self.head.cursor.load(Ordering::Acquire) & !SEALED;
        let tail = self.tail.load(Ordering::Acquire) & !SEALED;
        head..head + tail.saturating_sub(head).min(SLOTS)
    }

    #[inline]
    pub(super) fn reserve_single_push(&self) -> bool {
        if self
            .head
            .stage
            .compare_exchange(EMPTY, WRITING, Ordering::Acquire, Ordering::Relaxed)
            .is_ok()
        {
            return true;
        }
        self.expand_single();
        false
    }

    #[inline(always)]
    pub(super) fn write_single(&self, value: T) {
        let (address, reservation) = self.single_write_address();
        unsafe { address.write(value) };
        reservation.publish();
    }

    // The caller exclusively reserved the first slot in WRITING state.
    #[inline(always)]
    pub(super) fn single_write_address(&self) -> (*mut T, WriteReservation<'_>) {
        (
            self.head.first_slot.as_ptr(),
            WriteReservation::Stage(&self.head.stage),
        )
    }

    #[inline]
    pub(super) fn reserve_single_pop(&self) -> Option<bool> {
        let state = if super::Block::<T>::LARGE_VALUES {
            match self.head.stage.compare_exchange(
                FULL,
                READING,
                Ordering::Acquire,
                Ordering::Acquire,
            ) {
                Ok(_) => return Some(true),
                Err(state) => state,
            }
        } else {
            self.head.stage.load(Ordering::Acquire)
        };
        if state == TICKETS {
            None
        } else if !super::Block::<T>::LARGE_VALUES
            && state == FULL
            && self
                .head
                .stage
                .compare_exchange(FULL, READING, Ordering::Acquire, Ordering::Relaxed)
                .is_ok()
        {
            Some(true)
        } else if state == EXPANDING || state == FULL {
            self.reserve_single_pop_slow()
        } else {
            Some(false)
        }
    }

    #[cold]
    fn reserve_single_pop_slow(&self) -> Option<bool> {
        let backoff = Self::single_backoff();
        loop {
            match self.head.stage.load(Ordering::Acquire) {
                TICKETS => return None,
                EXPANDING => backoff.snooze(),
                FULL => {
                    if self
                        .head
                        .stage
                        .compare_exchange(FULL, READING, Ordering::Acquire, Ordering::Relaxed)
                        .is_ok()
                    {
                        return Some(true);
                    }
                }
                _ => return Some(false),
            }
        }
    }

    #[inline(always)]
    pub(super) unsafe fn read_single(&self) -> T {
        // READING excludes writes and expansion until the value has moved.
        let value = unsafe { self.head.first_slot.as_ptr().read() };
        self.head.stage.store(EMPTY, Ordering::Release);
        value
    }

    #[cold]
    pub(super) fn expand_single(&self) {
        let backoff = Self::single_backoff();
        loop {
            let state = self.head.stage.load(Ordering::Acquire);
            match state {
                TICKETS => return,
                EMPTY | FULL
                    if self
                        .head
                        .stage
                        .compare_exchange(state, EXPANDING, Ordering::Acquire, Ordering::Relaxed)
                        .is_ok() =>
                {
                    // The first value is already in ticket zero's payload.
                    // No thread can reserve a ticket until publication.
                    if state == FULL {
                        self.tail.store(1, Ordering::Relaxed);
                        self.stamp(0).store(1, Ordering::Relaxed);
                    }
                    self.head.stage.store(TICKETS, Ordering::Release);
                    return;
                }
                _ => backoff.snooze(),
            }
        }
    }

    #[inline(always)]
    fn stamp(&self, ticket: usize) -> &AtomicUsize {
        &self.stamps[ticket & MASK]
    }

    #[inline(always)]
    fn claim(cursor: &AtomicUsize, ticket: usize) -> Result<usize, usize> {
        cursor.compare_exchange_weak(ticket, ticket + 1, Ordering::AcqRel, Ordering::Acquire)
    }

    #[inline]
    pub(super) fn push_ticket(&self) -> Option<usize> {
        let ticket = self.tail.load(Ordering::Acquire);
        if ticket >= TICKET_LIMIT {
            return None;
        }
        if self.stamp(ticket).load(Ordering::Acquire) == ticket {
            return match Self::claim(&self.tail, ticket) {
                Ok(_) => Some(ticket),
                Err(current) => self.push_ticket_slow(current),
            };
        }
        self.push_ticket_slow(ticket)
    }

    #[cold]
    fn push_ticket_slow(&self, mut ticket: usize) -> Option<usize> {
        let backoff = Self::backoff();
        while ticket < TICKET_LIMIT {
            let stamp = self.stamp(ticket).load(Ordering::Acquire);
            if stamp == ticket {
                match Self::claim(&self.tail, ticket) {
                    Ok(_) => return Some(ticket),
                    Err(current) => ticket = current,
                }
                backoff.spin();
            } else {
                let head = self.head.cursor.load(Ordering::Acquire) & !SEALED;
                let current = self.tail.load(Ordering::Acquire);
                if current == ticket && ticket.saturating_sub(head) == SLOTS {
                    return None;
                }
                ticket = current;
                backoff.snooze();
            }
        }
        None
    }

    // The caller must own this producer reservation and publish it once.
    #[inline(always)]
    pub(super) unsafe fn write(&self, ticket: usize, value: T) {
        let (address, reservation) = unsafe { self.write_address(ticket) };
        unsafe { address.write(value) };
        reservation.publish();
    }

    #[inline(always)]
    pub(super) unsafe fn write_address(&self, ticket: usize) -> (*mut T, WriteReservation<'_>) {
        (
            unsafe { self.values.load(Ordering::Relaxed).add(ticket & MASK) },
            WriteReservation::Ticket {
                stamp: self.stamp(ticket),
                published: ticket + 1,
            },
        )
    }

    // Err means that consumers must use the promotion destination.
    #[inline]
    pub(super) fn pop_ticket(&self) -> Result<Option<usize>, ()> {
        let ticket = self.head.cursor.load(Ordering::Acquire);
        if ticket & SEALED != 0 {
            return Err(());
        }
        if self.stamp(ticket).load(Ordering::Acquire) == ticket + 1 {
            return match Self::claim(&self.head.cursor, ticket) {
                Ok(_) => Ok(Some(ticket)),
                Err(current) => self.pop_ticket_slow(current),
            };
        }
        self.pop_ticket_slow(ticket)
    }

    #[cold]
    fn pop_ticket_slow(&self, mut ticket: usize) -> Result<Option<usize>, ()> {
        let backoff = Self::backoff();
        while ticket & SEALED == 0 {
            let stamp = self.stamp(ticket).load(Ordering::Acquire);
            if stamp == ticket + 1 {
                match Self::claim(&self.head.cursor, ticket) {
                    Ok(_) => return Ok(Some(ticket)),
                    Err(current) => ticket = current,
                }
                backoff.spin();
            } else {
                let tail = self.tail.load(Ordering::Acquire);
                let current = self.head.cursor.load(Ordering::Acquire);
                if tail == ticket && current == ticket {
                    return Ok(None);
                }
                if tail & SEALED != 0 {
                    return Err(());
                }
                ticket = current;
                backoff.snooze();
            }
        }
        Err(())
    }

    // The caller must own this consumer reservation.
    #[inline(always)]
    pub(super) unsafe fn read(&self, ticket: usize) -> T {
        let value = unsafe {
            self.values
                .load(Ordering::Relaxed)
                .add(ticket & MASK)
                .read()
        };
        self.stamp(ticket).store(ticket + SLOTS, Ordering::Release);
        value
    }

    // Only the promotion initializer can seal the ring. Pending producers
    // own live tickets, and pending consumers own a free slot's prior ticket.
    pub(super) fn seal(&self) -> Range<usize> {
        self.expand_single();
        let tail = self.tail.fetch_or(SEALED, Ordering::AcqRel);
        let head = self.head.cursor.fetch_or(SEALED, Ordering::AcqRel);
        debug_assert!(tail >= head && tail - head <= SLOTS);
        let backoff = Self::backoff();
        for ticket in head..head + SLOTS {
            let settled = ticket + usize::from(ticket < tail);
            while self.stamp(ticket).load(Ordering::Acquire) != settled {
                backoff.snooze();
            }
            backoff.reset();
        }
        head..tail
    }

    // Sealing has drained every reservation. Move each live value once.
    pub(super) unsafe fn move_value(&self, ticket: usize) -> T {
        unsafe {
            self.values
                .load(Ordering::Relaxed)
                .add(ticket & MASK)
                .read()
        }
    }

    pub(super) unsafe fn release_payload(&self) {
        if let Some(ptr) = NonNull::new(self.values.swap(ptr::null_mut(), Ordering::Relaxed)) {
            drop(Payload(ptr));
        }
    }

    #[cfg(test)]
    pub(super) fn admission_is_sealed(&self) -> bool {
        self.head.cursor.load(Ordering::Acquire) & SEALED != 0
    }

    #[cfg(test)]
    pub(super) fn seed_empty_for_test(&self, ticket: usize) {
        assert!(self.snapshot().is_empty());
        self.head.cursor.store(ticket, Ordering::Relaxed);
        self.tail.store(ticket, Ordering::Relaxed);
        for position in ticket..ticket + SLOTS {
            self.stamp(position).store(position, Ordering::Relaxed);
        }
        self.head.stage.store(TICKETS, Ordering::Relaxed);
    }
}

impl<T> Drop for Ring<T> {
    fn drop(&mut self) {
        if let Some(ptr) = NonNull::new(*self.values.get_mut()) {
            let mut remaining = Remaining {
                payload: Payload(ptr),
                tickets: self.snapshot(),
            };
            remaining.drop_values();
        }
    }
}
