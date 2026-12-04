mod hashmap;
mod vec;
mod cell;
mod buffer;
mod array;
mod atomic;

pub use hashmap::AtomicHashMap;
pub use vec::AtomicVec;
pub use cell::AtomicCell;
pub use buffer::AtomicBuffer;
pub use array::AtomicArray;
pub use atomic::Atomic;

use std::alloc::{Layout, alloc, dealloc, handle_alloc_error};
use std::cell::Cell;
use std::mem::ManuallyDrop;
use std::ptr::NonNull;

struct CollectionAllocation {
    ptr: NonNull<u8>,
    layout: Layout,
}

// Store both independent slots under one thread-local destructor.
#[repr(C)]
struct HeaderCache {
    dense: Cell<Option<CollectionAllocation>>,
    array: Cell<Option<CollectionAllocation>>,
}

thread_local! {
    static HEADERS: HeaderCache = const {
        HeaderCache { dense: Cell::new(None), array: Cell::new(None) }
    };
}

enum HeaderSlot {
    Dense,
    Array,
}

impl HeaderSlot {
    #[inline]
    fn entry(self, cache: &HeaderCache) -> &Cell<Option<CollectionAllocation>> {
        match self {
            Self::Dense => &cache.dense,
            Self::Array => &cache.array,
        }
    }
}

impl CollectionAllocation {
    #[inline]
    fn new(layout: Layout) -> Self {
        let ptr =
            NonNull::new(unsafe { alloc(layout) }).unwrap_or_else(|| handle_alloc_error(layout));
        Self { ptr, layout }
    }

    #[inline]
    fn into_raw(self) -> NonNull<u8> {
        ManuallyDrop::new(self).ptr
    }

    #[inline]
    fn take_header(slot: HeaderSlot, layout: Layout) -> Self {
        HEADERS
            .try_with(|cache| slot.entry(cache).take())
            .ok()
            .flatten()
            .filter(|allocation| allocation.layout == layout)
            .unwrap_or_else(|| Self::new(layout))
    }

    #[inline]
    fn recycle_header(self, slot: HeaderSlot) {
        // The released header has no live values. On thread shutdown or if
        // this slot is occupied, the allocation drops normally.
        let _ = HEADERS.try_with(move |cache| {
            let slot = slot.entry(cache);
            // The thread owns the Cell. The read ends before it can change.
            if unsafe { (*slot.as_ptr()).is_none() } {
                slot.set(Some(self));
            }
        });
    }
}

impl Drop for CollectionAllocation {
    #[inline]
    fn drop(&mut self) {
        unsafe { dealloc(self.ptr.as_ptr(), self.layout) };
    }
}

#[cfg(test)]
mod tests {
    use super::{CollectionAllocation, HeaderSlot};
    use std::alloc::Layout;

    #[test]
    fn collection_header_slots_reuse_independent_allocations() {
        let layout = Layout::new::<usize>();
        let dense = CollectionAllocation::take_header(HeaderSlot::Dense, layout);
        let array = CollectionAllocation::take_header(HeaderSlot::Array, layout);
        let dense_ptr = dense.ptr;
        let array_ptr = array.ptr;
        dense.recycle_header(HeaderSlot::Dense);
        array.recycle_header(HeaderSlot::Array);

        assert_eq!(
            CollectionAllocation::take_header(HeaderSlot::Array, layout).ptr,
            array_ptr
        );
        assert_eq!(
            CollectionAllocation::take_header(HeaderSlot::Dense, layout).ptr,
            dense_ptr
        );
    }
}
