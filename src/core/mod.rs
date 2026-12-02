pub mod backoff;
pub(crate) mod coord;
pub(crate) mod futex;
pub(crate) mod mutex;
pub mod scondvar;
pub(crate) mod serial;
pub(crate) mod smutex;
pub(crate) mod storage_pin;
pub(crate) mod thread;

/// Bound forgotten-clone counts before overflow can free live storage.
#[inline]
pub(crate) fn increment_ref_count(count: &std::sync::atomic::AtomicUsize) {
    if count.fetch_add(1, std::sync::atomic::Ordering::Relaxed) >= isize::MAX as usize {
        std::process::abort();
    }
}

#[inline]
pub(crate) fn is_builtin_scalar<T>() -> bool {
    use std::any::TypeId;

    // The candidate types cannot carry lifetimes. A match therefore also
    // guarantees that Copy, Clone and equality cannot call user code.
    let id = typeid::of::<T>();
    macro_rules! matches_type {
        ($($scalar:ty),+) => { $(id == TypeId::of::<$scalar>())||+ };
    }
    matches_type!(
        bool, char, u8, u16, u32, u64, u128, usize, i8, i16, i32, i64, i128, isize, f32, f64
    )
}
