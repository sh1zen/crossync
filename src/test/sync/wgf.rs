#[cfg(test)]
mod tests_watch_guard_ref {
    use crate::sync::{RwLock, WatchGuardRef};
    use std::any::Any;
    use std::sync::{Arc, Barrier};
    use std::thread;

    // ==================== BASIC FUNCTIONALITY ====================

    #[test]
    fn test_deref() {
        let lock = RwLock::new(42i32);
        let guard = lock.lock_shared();

        assert_eq!(*guard, 42);
    }

    #[test]
    fn test_deref_complex_type() {
        let lock = RwLock::new(vec![1, 2, 3]);
        let guard = lock.lock_shared();

        assert_eq!(guard.len(), 3);
        assert_eq!(guard[0], 1);
        assert_eq!(guard.first(), Some(&1));
    }

    // ==================== LOCK STATE ====================

    #[test]
    fn test_is_locked() {
        let lock = RwLock::new(0);

        let guard = lock.lock_shared();
        assert!(guard.is_locked());

        drop(guard);
    }

    #[test]
    fn test_drop_releases_lock() {
        let lock = RwLock::new(0);

        {
            let _guard = lock.lock_shared();
        }

        // Deve poter acquisire exclusive dopo shared rilasciato
        let _guard2 = lock.lock_exclusive();
    }

    #[test]
    fn test_multiple_shared_guards() {
        let lock = RwLock::new(42);

        let g1 = lock.lock_shared();
        let g2 = lock.lock_shared();
        let g3 = lock.lock_shared();

        assert_eq!(*g1, 42);
        assert_eq!(*g2, 42);
        assert_eq!(*g3, 42);
    }

    // ==================== PARTIAL_EQ ====================

    #[test]
    fn test_partial_eq() {
        let lock = RwLock::new(42i32);
        let guard = lock.lock_shared();

        assert!(guard == 42);
        assert!(guard != 0);
    }

    #[test]
    fn test_partial_eq_string() {
        let lock = RwLock::new(String::from("channels"));
        let guard = lock.lock_shared();

        assert!(guard == "channels");
        assert!(guard != "other");
    }

    #[test]
    fn test_partial_eq_vec() {
        let lock = RwLock::new(vec![1, 2, 3]);
        let guard = lock.lock_shared();

        assert!(guard == vec![1, 2, 3]);
        assert!(guard == [1, 2, 3].as_slice());
        assert!(guard != vec![1, 2]);
    }

    // ==================== DEBUG ====================

    #[test]
    fn test_debug() {
        let lock = RwLock::new(42);
        let guard = lock.lock_shared();

        let debug_str = format!("{:?}", guard);
        assert!(debug_str.contains("WatchGuardRef"));
        assert!(debug_str.contains("data"));
        assert!(debug_str.contains("lock"));
    }

    // ==================== DOWNCAST ====================

    #[test]
    fn test_downcast_read_only() {
        let lock = RwLock::new(Box::new(vec![1, 2, 3]) as Box<dyn Any>);

        let guard = lock.lock_shared();
        unsafe {
            let vec_guard = WatchGuardRef::downcast::<Vec<i32>>(guard).unwrap();
            assert_eq!(vec_guard.len(), 3);
            assert_eq!(vec_guard[0], 1);
            assert_eq!(vec_guard.iter().sum::<i32>(), 6);
        }
    }

    #[test]
    fn test_downcast_wrong_type() {
        let lock = RwLock::new(Box::new(42i32) as Box<dyn Any>);

        let guard = lock.lock_shared();
        unsafe {
            let result = WatchGuardRef::downcast::<String>(guard);
            assert!(result.is_err());

            // Il guard originale viene restituito
            let original = result.unwrap_err();
            assert!(original.is_locked());
        }
    }

    #[test]
    fn test_downcast_multiple_readers() {
        let lock = RwLock::new(Box::new(String::from("shared")) as Box<dyn Any>);

        let g1 = lock.lock_shared();
        let g2 = lock.lock_shared();

        unsafe {
            let str_g1 = WatchGuardRef::downcast::<String>(g1).unwrap();
            let str_g2 = WatchGuardRef::downcast::<String>(g2).unwrap();

            assert_eq!(*str_g1, "shared");
            assert_eq!(*str_g2, "shared");
        }
    }

    // ==================== CONCURRENT ====================

    #[test]
    fn test_concurrent_shared_readers() {
        let lock = Arc::new(RwLock::new(42i64));
        let barrier = Arc::new(Barrier::new(8));
        let sum = Arc::new(std::sync::atomic::AtomicI64::new(0));

        let handles: Vec<_> = (0..8)
            .map(|_| {
                let l = lock.clone();
                let b = barrier.clone();
                let s = sum.clone();
                thread::spawn(move || {
                    b.wait();
                    for _ in 0..500 {
                        let guard = l.lock_shared();
                        s.fetch_add(*guard, std::sync::atomic::Ordering::Relaxed);
                    }
                })
            })
            .collect();

        for h in handles {
            h.join().unwrap();
        }
        assert_eq!(sum.load(std::sync::atomic::Ordering::SeqCst), 42 * 8 * 500);
    }

    #[test]
    fn test_concurrent_downcast_readers() {
        let lock = Arc::new(RwLock::new(Box::new(100i64) as Box<dyn Any + Send + Sync>));
        let barrier = Arc::new(Barrier::new(4));
        let sum = Arc::new(std::sync::atomic::AtomicI64::new(0));

        let handles: Vec<_> = (0..4)
            .map(|_| {
                let l = lock.clone();
                let b = barrier.clone();
                let s = sum.clone();
                thread::spawn(move || {
                    b.wait();
                    for _ in 0..200 {
                        let guard = l.lock_shared();
                        if let Some(val) = (**guard).downcast_ref::<i64>() {
                            s.fetch_add(*val, std::sync::atomic::Ordering::Relaxed);
                        }
                    }
                })
            })
            .collect();

        for h in handles {
            h.join().unwrap();
        }
        assert_eq!(sum.load(std::sync::atomic::Ordering::SeqCst), 100 * 4 * 200);
    }

    #[test]
    fn test_concurrent_readers_with_writer() {
        let lock = Arc::new(RwLock::new(0i64));
        let barrier = Arc::new(Barrier::new(5));

        // 4 readers
        let readers: Vec<_> = (0..4)
            .map(|_| {
                let l = lock.clone();
                let b = barrier.clone();
                thread::spawn(move || {
                    b.wait();
                    for _ in 0..500 {
                        let guard = l.lock_shared();
                        let _ = *guard; // Just read
                    }
                })
            })
            .collect();

        // 1 writer
        let l = lock.clone();
        let b = barrier.clone();
        let writer = thread::spawn(move || {
            b.wait();
            for i in 0..100 {
                let mut guard = l.lock_exclusive();
                *guard = i;
            }
        });

        for r in readers {
            r.join().unwrap();
        }
        writer.join().unwrap();

        assert_eq!(*lock.lock_shared(), 99);
    }

    // ==================== EDGE CASES ====================

    #[test]
    fn test_zero_sized_type() {
        let lock = RwLock::new(());

        let g1 = lock.lock_shared();
        let g2 = lock.lock_shared();

        drop(g1);
        drop(g2);
    }

    #[test]
    fn test_nested_reference() {
        let inner = Arc::new(42);
        let lock = RwLock::new(inner.clone());

        let guard = lock.lock_shared();
        assert_eq!(**guard, 42);
    }

    #[test]
    fn test_sequential_guards() {
        let lock = RwLock::new(42);

        for _ in 0..100 {
            let guard = lock.lock_shared();
            assert_eq!(*guard, 42);
        }
    }
}
