use std::sync::atomic::{AtomicU32, AtomicU64, AtomicUsize};
use windows_sys::Win32::System::Threading::INFINITE;
use windows_sys::Win32::System::Threading::{WaitOnAddress, WakeByAddressAll, WakeByAddressSingle};

#[inline]
pub(crate) fn wait(a: &AtomicU32, expected: u32) {
    let ptr: *const AtomicU32 = a;
    let expected_ptr: *const u32 = &expected;
    unsafe { WaitOnAddress(ptr.cast(), expected_ptr.cast(), size_of::<u32>(), INFINITE) };
}

#[inline]
pub(crate) fn wait_u64(a: &AtomicU64, expected: u64) {
    unsafe {
        WaitOnAddress(
            std::ptr::from_ref(a).cast(),
            std::ptr::from_ref(&expected).cast(),
            size_of::<u64>(),
            INFINITE,
        )
    };
}

#[inline]
pub(crate) fn wake_u64(a: &AtomicU64) {
    unsafe { WakeByAddressAll(std::ptr::from_ref(a).cast()) };
}

#[inline]
pub(crate) fn wait_usize(a: &AtomicUsize, expected: usize) {
    let ptr: *const AtomicUsize = a;
    let expected_ptr: *const usize = &expected;
    unsafe {
        WaitOnAddress(
            ptr.cast(),
            expected_ptr.cast(),
            size_of::<usize>(),
            INFINITE,
        )
    };
}

#[inline]
pub(crate) fn wake_usize(a: &AtomicUsize, all: bool) {
    let ptr = std::ptr::from_ref(a).cast();
    unsafe {
        if all {
            WakeByAddressAll(ptr);
        } else {
            WakeByAddressSingle(ptr);
        }
    }
}

#[inline]
pub(crate) fn wake_one(ptr: *const AtomicU32) {
    unsafe { WakeByAddressSingle(ptr.cast()) };
}

#[inline]
pub(crate) fn wake_all(ptr: *const AtomicU32) {
    unsafe { WakeByAddressAll(ptr.cast()) };
}
