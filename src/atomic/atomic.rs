use crate::core::is_builtin_scalar;
use crate::core::serial::{MAX_SHORT_BYTES, ScopedSerialMutex};
use std::cell::UnsafeCell;
use std::fmt;
use std::ops::{Add, BitAnd, BitOr, BitXor, Sub};

/// A generic atomic type that provides thread-safe access to **ANY** type `T`.
/// Serializes access, including read callbacks, between threads.
///
/// Unlike std atomics which only work with primitive types, this works with:
/// - Primitives (bool, integers, floats)
/// - Structs and enums
/// - Strings and collections
/// - Any custom type
pub struct Atomic<T> {
    mutex: ScopedSerialMutex,
    value: UnsafeCell<T>,
}

// Reads are serialized between threads, including interior mutation through &T.
unsafe impl<T: Send> Sync for Atomic<T> {}
unsafe impl<T: Send> Send for Atomic<T> {}

/// Core operations - work with ANY type T
impl<T> Atomic<T> {
    /// Creates a new atomic value.
    pub fn new(value: T) -> Self {
        Self {
            mutex: ScopedSerialMutex::new(),
            value: UnsafeCell::new(value),
        }
    }

    /// Consumes the atomic and returns the contained value.
    pub fn into_inner(self) -> T {
        self.value.into_inner()
    }

    /// Returns a mutable reference to the underlying value.
    /// This is safe because it requires a mutable reference to self.
    pub fn get_mut(&mut self) -> &mut T {
        self.value.get_mut()
    }

    /// Applies a function to the value and returns the result.
    /// The function receives an immutable reference to the value.
    pub fn with<F, R>(&self, f: F) -> R
    where
        F: FnOnce(&T) -> R,
    {
        self.mutex.with_read(|| unsafe { f(&*self.value.get()) })
    }

    /// Applies a function to the value mutably.
    /// The function receives a mutable reference to modify the value.
    pub fn with_mut<F, R>(&self, f: F) -> R
    where
        F: FnOnce(&mut T) -> R,
    {
        let _guard = self.mutex.write_guard();
        unsafe { f(&mut *self.value.get()) }
    }

    /// Replaces the value with a new one computed from a closure.
    /// Returns the old value.
    pub fn replace_with<F>(&self, f: F) -> T
    where
        F: FnOnce(&T) -> T,
    {
        let _guard = self.mutex.write_guard();
        unsafe {
            let new = f(&*self.value.get());
            std::mem::replace(&mut *self.value.get(), new)
        }
    }

    /// Updates the value using a closure.
    /// The closure receives a mutable reference and can modify in-place.
    pub fn update<F>(&self, f: F)
    where
        F: FnOnce(&mut T),
    {
        let _guard = self.mutex.write_guard();
        unsafe { f(&mut *self.value.get()) }
    }

    /// Tries to update the value using a closure.
    /// Returns Ok(()) if the closure returns true, Err(()) otherwise.
    pub fn try_update<F>(&self, f: F) -> Result<(), ()>
    where
        F: FnOnce(&mut T) -> bool,
    {
        let _guard = self.mutex.write_guard();
        unsafe {
            if f(&mut *self.value.get()) {
                Ok(())
            } else {
                Err(())
            }
        }
    }

    /// The operation must do bounded work and must not call user code.
    #[inline]
    fn with_short_read<R>(&self, f: impl FnOnce(&T) -> R) -> R {
        self.mutex
            .with_short_read(|| unsafe { f(&*self.value.get()) })
    }

    /// The operation must do bounded work and must not call user code.
    #[inline]
    fn with_short_write<R>(&self, f: impl FnOnce(&mut T) -> R) -> R {
        self.mutex
            .with_short_write(|| unsafe { f(&mut *self.value.get()) })
    }

    #[inline]
    fn with_scalar_write<R>(&self, f: impl FnOnce(&mut T) -> R) -> R {
        // Only the built-in implementations are known to avoid user code.
        if is_builtin_scalar::<T>() {
            self.with_short_write(f)
        } else {
            self.with_mut(f)
        }
    }

    /// The short operation must do bounded work and must not call user code.
    #[inline]
    fn with_short_write_or<R, I>(
        &self,
        input: I,
        short: impl FnOnce(&mut T, I) -> Result<R, I>,
        long: impl FnOnce(&mut T, I) -> R,
    ) -> R {
        self.mutex.with_short_write_or(
            input,
            |input| unsafe { short(&mut *self.value.get(), input) },
            |input| unsafe { long(&mut *self.value.get(), input) },
        )
    }
}

/// Operations for Clone types
impl<T: Clone> Atomic<T> {
    /// Loads a clone of the value from the atomic.
    pub fn load(&self) -> T {
        if is_builtin_scalar::<T>() {
            self.with_short_read(T::clone)
        } else {
            self.with(T::clone)
        }
    }

    /// Stores a value into the atomic.
    pub fn store(&self, val: T) {
        // Destructors may reenter the container after the replacement is visible.
        drop(self.swap(val));
    }

    /// Swaps the value, returning the previous value.
    pub fn swap(&self, val: T) -> T {
        unsafe { self.mutex.replace(self.value.get(), val) }
    }

    /// Takes the value, replacing it with a default.
    pub fn take_default(&self) -> T
    where
        T: Default,
    {
        self.swap(T::default())
    }
}

/// Operations for Copy types (optimized, no cloning)
impl<T: Copy> Atomic<T> {
    /// Loads a copy of the value (optimized for Copy types).
    pub fn load_copy(&self) -> T {
        // All shared access to the initialized value uses this lock.
        unsafe { self.mutex.copy_value(self.value.get()) }
    }

    /// Swaps the value, returning the previous value (optimized for Copy types).
    pub fn swap_copy(&self, val: T) -> T {
        unsafe { self.mutex.replace(self.value.get(), val) }
    }

    #[inline]
    fn fetch_integer_arithmetic<const ADD: bool>(
        &self,
        rhs: T,
        fallback: impl FnOnce(&mut T, T) -> T,
    ) -> T {
        let id = typeid::of::<T>();
        macro_rules! try_integer_types {
            ($($int:ty),+ $(,)?) => {
                $(if id == std::any::TypeId::of::<$int>() {
                    return self.with_short_write_or(rhs, |value, rhs| {
                        let old = *value;
                        // The exact type match makes both pointer casts valid.
                        let ptr = std::ptr::from_mut(value).cast::<$int>();
                        let lhs = unsafe { ptr.read() };
                        let operand = unsafe { std::ptr::from_ref(&rhs).cast::<$int>().read() };
                        let result = if ADD {
                            lhs.checked_add(operand)
                        } else {
                            lhs.checked_sub(operand)
                        };
                        let Some(result) = result else {
                            // Preserve the configured overflow behavior. A
                            // panic hook must run with the owner tracked.
                            return Err(rhs);
                        };
                        unsafe { ptr.write(result) };
                        Ok(old)
                    }, fallback);
                })+
            };
        }
        try_integer_types!(
            u8, u16, u32, u64, u128, usize, i8, i16, i32, i64, i128, isize
        );
        self.with_mut(|value| fallback(value, rhs))
    }
}

/// Compare and exchange operations
impl<T: Clone + PartialEq> Atomic<T> {
    /// Stores a value if the current value is the same as `current`.
    /// Returns `Ok(old_value)` on success, `Err(current_value)` on failure.
    pub fn compare_exchange(&self, current: T, new: T) -> Result<T, T> {
        if is_builtin_scalar::<T>() {
            return self.with_short_write(|value| {
                let old = T::clone(value);
                if old == current {
                    *value = new;
                    Ok(old)
                } else {
                    Err(old)
                }
            });
        }
        let _guard = self.mutex.write_guard();
        unsafe {
            let val = (*self.value.get()).clone();
            if val == current {
                *self.value.get() = new;
                Ok(val)
            } else {
                Err(val)
            }
        }
    }

    /// Weak version of compare_exchange (same as strong for sync-based impl).
    pub fn compare_exchange_weak(&self, current: T, new: T) -> Result<T, T> {
        self.compare_exchange(current, new)
    }

    /// Compares and sets the value, returning the previous value.
    pub fn compare_and_swap(&self, current: T, new: T) -> T {
        match self.compare_exchange(current, new) {
            Ok(val) | Err(val) => val,
        }
    }

    /// Fetches the value and updates it with a function.
    pub fn fetch_update<F>(&self, mut f: F) -> Result<T, T>
    where
        F: FnMut(&T) -> Option<T>,
    {
        let _guard = self.mutex.write_guard();
        unsafe {
            let old = (*self.value.get()).clone();
            if let Some(new) = f(&old) {
                *self.value.get() = new;
                Ok(old)
            } else {
                Err(old)
            }
        }
    }
}

// Numeric operations for Copy types
impl<T: Copy + Add<Output = T>> Atomic<T> {
    /// Adds to the current value, returning the previous value.
    pub fn fetch_add(&self, val: T) -> T {
        self.fetch_integer_arithmetic::<true>(val, |value, val| {
            let old = *value;
            *value = old + val;
            old
        })
    }
}

impl<T: Copy + Sub<Output = T>> Atomic<T> {
    /// Subtracts from the current value, returning the previous value.
    pub fn fetch_sub(&self, val: T) -> T {
        self.fetch_integer_arithmetic::<false>(val, |value, val| {
            let old = *value;
            *value = old - val;
            old
        })
    }
}

// Bitwise operations for Copy types (excluding bool to avoid conflicts)
impl<T: Copy + BitAnd<Output = T>> Atomic<T> {
    /// Performs bitwise AND, returning the previous value.
    pub fn fetch_and_bits(&self, val: T) -> T {
        self.with_scalar_write(|value| {
            let old = *value;
            *value = old & val;
            old
        })
    }
}

impl<T: Copy + BitOr<Output = T>> Atomic<T> {
    /// Performs bitwise OR, returning the previous value.
    pub fn fetch_or_bits(&self, val: T) -> T {
        self.with_scalar_write(|value| {
            let old = *value;
            *value = old | val;
            old
        })
    }
}

impl<T: Copy + BitXor<Output = T>> Atomic<T> {
    /// Performs bitwise XOR, returning the previous value.
    pub fn fetch_xor_bits(&self, val: T) -> T {
        self.with_scalar_write(|value| {
            let old = *value;
            *value = old ^ val;
            old
        })
    }
}

impl<T: Copy + PartialOrd> Atomic<T> {
    /// Stores the maximum of the current value and `val`, returning the previous value.
    pub fn fetch_max(&self, val: T) -> T {
        self.with_scalar_write(|value| {
            let old = *value;
            if val > old {
                *value = val;
            }
            old
        })
    }

    /// Stores the minimum of the current value and `val`, returning the previous value.
    pub fn fetch_min(&self, val: T) -> T {
        self.with_scalar_write(|value| {
            let old = *value;
            if val < old {
                *value = val;
            }
            old
        })
    }
}

// Boolean-specific operations
impl Atomic<bool> {
    /// Performs logical AND, returning the previous value.
    pub fn fetch_and(&self, val: bool) -> bool {
        self.with_short_write(|value| {
            let old = *value;
            *value = old && val;
            old
        })
    }

    /// Performs logical OR, returning the previous value.
    pub fn fetch_or(&self, val: bool) -> bool {
        self.with_short_write(|value| {
            let old = *value;
            *value = old || val;
            old
        })
    }

    /// Performs logical XOR, returning the previous value.
    pub fn fetch_xor(&self, val: bool) -> bool {
        self.with_short_write(|value| {
            let old = *value;
            *value = old != val;
            old
        })
    }

    /// Performs logical NAND, returning the previous value.
    pub fn fetch_nand(&self, val: bool) -> bool {
        self.with_short_write(|value| {
            let old = *value;
            *value = !(old && val);
            old
        })
    }
}

// Integer-specific nand operation
macro_rules! impl_nand {
    ($($t:ty),*) => {
        $(
            impl Atomic<$t> {
                /// Performs bitwise NAND, returning the previous value.
                pub fn fetch_nand(&self, val: $t) -> $t {
                    self.with_short_write(|value| {
                        let old = *value;
                        *value = !(old & val);
                        old
                    })
                }
            }
        )*
    };
}

impl_nand!(
    i8, i16, i32, i64, i128, isize, u8, u16, u32, u64, u128, usize
);

// String-specific operations
impl Atomic<String> {
    /// Appends a string slice to the atomic string.
    pub fn push_str(&self, s: &str) {
        if s.len() <= MAX_SHORT_BYTES {
            self.with_short_write_or(
                s,
                |string, s| {
                    if s.len() > string.capacity() - string.len() {
                        return Err(s);
                    }
                    string.push_str(s);
                    Ok(())
                },
                String::push_str,
            );
        } else {
            self.update(|string| string.push_str(s));
        }
    }

    /// Clears the string.
    pub fn clear(&self) {
        self.with_short_write(String::clear);
    }

    /// Returns the length of the string.
    pub fn len(&self) -> usize {
        self.with_short_read(String::len)
    }

    /// Returns true if the string is empty.
    pub fn is_empty(&self) -> bool {
        self.with_short_read(String::is_empty)
    }
}

// Vec-specific operations
impl<T: Clone> Atomic<Vec<T>> {
    /// Pushes an element to the vector.
    pub fn push(&self, value: T) {
        if size_of::<T>() <= MAX_SHORT_BYTES {
            self.with_short_write_or(
                value,
                |vec, value| {
                    if vec.len() == vec.capacity() {
                        return Err(value);
                    }
                    vec.push(value);
                    Ok(())
                },
                Vec::push,
            );
        } else {
            self.update(|vec| vec.push(value));
        }
    }

    /// Pops an element from the vector.
    pub fn pop(&self) -> Option<T> {
        if size_of::<T>() <= MAX_SHORT_BYTES {
            self.with_short_write(Vec::pop)
        } else {
            self.with_mut(Vec::pop)
        }
    }

    /// Returns the length of the vector.
    pub fn len(&self) -> usize {
        self.with_short_read(Vec::len)
    }

    /// Returns true if the vector is empty.
    pub fn is_empty(&self) -> bool {
        self.with_short_read(Vec::is_empty)
    }

    /// Clears the vector.
    pub fn clear(&self) {
        if std::mem::needs_drop::<T>() {
            self.update(Vec::clear);
        } else {
            self.with_short_write(Vec::clear);
        }
    }

    /// Extends the vector with elements from an iterator.
    pub fn extend<I>(&self, iter: I)
    where
        I: IntoIterator<Item = T>,
    {
        self.update(|vec| vec.extend(iter));
    }
}

// Option-specific operations
impl<T: Clone> Atomic<Option<T>> {
    /// Returns true if the option is Some.
    pub fn is_some(&self) -> bool {
        self.with_short_read(Option::is_some)
    }

    /// Returns true if the option is None.
    pub fn is_none(&self) -> bool {
        self.with_short_read(Option::is_none)
    }

    /// Takes the value out of the option, leaving None in its place.
    pub fn take(&self) -> Option<T> {
        self.swap(None)
    }

    /// Replaces the value, returning the old value.
    pub fn replace(&self, value: T) -> Option<T> {
        self.swap(Some(value))
    }
}

impl<T: Clone + fmt::Debug> fmt::Debug for Atomic<T> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let value = self.load();
        f.debug_struct("Atomic").field("value", &value).finish()
    }
}

impl<T: Default> Default for Atomic<T> {
    fn default() -> Self {
        Self::new(T::default())
    }
}

impl<T> From<T> for Atomic<T> {
    fn from(value: T) -> Self {
        Self::new(value)
    }
}
