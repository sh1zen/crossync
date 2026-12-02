mod tests_atomic_wrapper {
    use crate::atomic::Atomic;
    use std::cell::Cell;
    use std::panic::{AssertUnwindSafe, catch_unwind};
    use std::sync::Arc;
    use std::thread;

    #[test]
    fn test_custom_struct_load_store() {
        #[derive(Debug, Clone, PartialEq)]
        struct Person {
            name: String,
            age: u32,
        }

        let atomic = Atomic::new(Person {
            name: "Alice".into(),
            age: 30,
        });

        assert_eq!(atomic.load().name, "Alice");

        atomic.store(Person {
            name: "Bob".into(),
            age: 25,
        });

        assert_eq!(atomic.load().age, 25);
    }

    #[test]
    fn test_enum_usage() {
        #[derive(Debug, Clone, PartialEq)]
        enum State {
            Idle,
            Running(u32),
            Stopped,
        }

        let atomic = Atomic::new(State::Idle);
        atomic.store(State::Running(10));
        assert_eq!(atomic.load(), State::Running(10));

        atomic.update(|s| *s = State::Stopped);
        assert_eq!(atomic.load(), State::Stopped);
    }

    // -----------------------------
    // Closure-based access
    // -----------------------------

    #[test]
    fn test_with_and_with_mut() {
        #[derive(Clone)]
        struct Counter {
            count: u32,
        }

        let atomic = Atomic::new(Counter { count: 0 });

        let c = atomic.with(|v| v.count);
        assert_eq!(c, 0);

        atomic.with_mut(|v| v.count += 5);
        assert_eq!(atomic.with(|v| v.count), 5);
    }

    #[test]
    fn copy_and_move_operations_preserve_reentrant_access_rules() {
        let atomic = Atomic::new(7);
        atomic.with(|value| {
            assert_eq!(atomic.load(), *value);
            assert_eq!(atomic.load_copy(), *value);
            assert!(catch_unwind(AssertUnwindSafe(|| atomic.swap_copy(8))).is_err());
            assert_eq!(atomic.load_copy(), 7);
        });
        atomic.with_mut(|value| {
            assert!(catch_unwind(AssertUnwindSafe(|| atomic.load_copy())).is_err());
            assert!(catch_unwind(AssertUnwindSafe(|| atomic.store(9))).is_err());
            *value = 10;
        });
        assert_eq!(atomic.swap_copy(11), 10);

        let text = Atomic::new(String::from("owned"));
        text.with(|value| {
            assert_eq!(text.len(), value.len());
            assert!(!text.is_empty());
            assert!(catch_unwind(AssertUnwindSafe(|| text.clear())).is_err());
        });
        assert_eq!(text.swap(String::from("replacement")), "owned");
        assert_eq!(text.into_inner(), "replacement");
    }

    #[test]
    fn scalar_operations_preserve_copy_and_partial_order_semantics() {
        let bits = Atomic::new(0b1100u8);
        assert_eq!(bits.fetch_and_bits(0b1010), 0b1100);
        assert_eq!(bits.fetch_or_bits(0b0010), 0b1000);
        assert_eq!(bits.fetch_xor_bits(0b0011), 0b1010);
        assert_eq!(bits.load(), 0b1001);

        let number = Atomic::new(1.5f64);
        assert_eq!(number.fetch_max(f64::NAN), 1.5);
        assert_eq!(number.fetch_min(-1.5), 1.5);
        assert_eq!(number.compare_exchange(f64::NAN, 2.0), Err(-1.5));
        assert_eq!(number.load(), -1.5);
    }

    #[test]
    fn integer_arithmetic_preserves_overflow_behavior_and_releases_the_hold() {
        let value = Atomic::new(u8::MAX);
        let native = catch_unwind(|| std::hint::black_box(u8::MAX) + std::hint::black_box(1));
        let result = catch_unwind(AssertUnwindSafe(|| value.fetch_add(1)));
        if let Ok(next) = native {
            assert_eq!(result.unwrap(), u8::MAX);
            assert_eq!(value.swap_copy(10), next);
        } else {
            assert!(result.is_err());
            assert_eq!(value.swap_copy(10), u8::MAX);
        }
        assert_eq!(value.fetch_sub(3), 10);
        assert_eq!(value.load(), 7);
    }

    #[test]
    fn clone_and_update_preserve_user_code_and_unwind() {
        #[derive(PartialEq)]
        struct Value<'a> {
            name: &'a str,
            clones: &'a Cell<usize>,
        }

        impl Clone for Value<'_> {
            fn clone(&self) -> Self {
                self.clones.set(self.clones.get() + 1);
                Self {
                    name: self.name,
                    clones: self.clones,
                }
            }
        }

        let name = String::from("borrowed");
        let clones = Cell::new(0);
        let calls = Cell::new(0);
        let atomic = Atomic::new(Value {
            name: &name,
            clones: &clones,
        });
        assert_eq!(atomic.load().name, "borrowed");
        assert_eq!(clones.get(), 1);
        assert!(
            catch_unwind(AssertUnwindSafe(|| {
                let _ = atomic.fetch_update(|old| {
                    calls.set(calls.get() + 1);
                    assert_eq!(old.name, "borrowed");
                    panic!("test panic");
                });
            }))
            .is_err()
        );
        assert_eq!(calls.get(), 1);
        assert_eq!(clones.get(), 2);
        assert_eq!(atomic.with(|value| value.name), "borrowed");
        let result = atomic.fetch_update(|old| {
            calls.set(calls.get() + 1);
            Some(Value {
                name: "updated",
                clones: old.clones,
            })
        });
        assert_eq!(result.ok().map(|old| old.name), Some("borrowed"));
        assert_eq!(atomic.into_inner().name, "updated");
        assert_eq!(calls.get(), 2);
        assert_eq!(clones.get(), 3);
    }

    // -----------------------------
    // String / Vec / Option helpers
    // -----------------------------

    #[test]
    fn test_string_ops() {
        let atomic = Atomic::new(String::from("hi"));

        atomic.push_str(" there");
        assert_eq!(atomic.load(), "hi there");

        atomic.clear();
        assert!(atomic.is_empty());
    }

    #[test]
    fn test_vec_ops() {
        let atomic = Atomic::new(Vec::<i32>::new());

        atomic.push(1);
        atomic.push(2);
        assert_eq!(atomic.len(), 2);

        assert_eq!(atomic.pop(), Some(2));
        assert_eq!(atomic.len(), 1);
    }

    #[test]
    fn test_option_ops() {
        let atomic = Atomic::new(Some(10));

        assert!(atomic.is_some());
        assert_eq!(atomic.take(), Some(10));
        assert!(atomic.is_none());

        assert_eq!(atomic.replace(20), None);
        assert_eq!(atomic.load(), Some(20));
    }

    // -----------------------------
    // Drop correctness / leak detection
    // -----------------------------

    #[test]
    fn test_drop_exactly_once_replace_with() {
        use std::sync::atomic::{AtomicUsize, Ordering};

        static DROPS: AtomicUsize = AtomicUsize::new(0);

        #[derive(Clone)]
        struct DropCounter;

        impl Drop for DropCounter {
            fn drop(&mut self) {
                DROPS.fetch_add(1, Ordering::SeqCst);
            }
        }

        {
            let atomic = Atomic::new(DropCounter);
            let _old = atomic.replace_with(|_| DropCounter);
        }

        assert_eq!(DROPS.load(Ordering::SeqCst), 2);
    }

    #[test]
    fn test_rc_not_leaked() {
        use std::rc::Rc;

        let weak = {
            let rc = Rc::new(());
            let weak = Rc::downgrade(&rc);

            {
                let atomic = Atomic::new(rc.clone());
                atomic.store(Rc::new(()));
            }

            // Drop the last strong reference
            drop(rc);

            weak
        };

        assert!(weak.upgrade().is_none());
    }

    // -----------------------------
    // Panic safety
    // -----------------------------

    #[test]
    fn test_replace_with_safe() {
        #[derive(Clone, PartialEq, Debug)]
        struct Data {
            value: i32,
        }

        let atomic = Atomic::new(Data { value: 10 });

        let old = atomic.replace_with(|d| Data { value: d.value * 2 });

        assert_eq!(old.value, 10);
        assert_eq!(atomic.load().value, 20);
    }

    #[test]
    fn test_update_safe() {
        let atomic = Atomic::new(vec![1, 2, 3]);

        // Simula un “fallimento” senza panic
        let result: Result<(), ()> = atomic.try_update(|v| {
            if v.len() > 0 {
                v.push(4);
                false // simula "non successo"
            } else {
                true
            }
        });

        assert!(result.is_err());
        let v = atomic.load();
        assert_eq!(v, vec![1, 2, 3, 4]); // modificato in-place, ma nessun panic
    }

    // -----------------------------
    // Compare-and-swap semantics
    // -----------------------------

    #[test]
    fn test_compare_exchange() {
        let atomic = Atomic::new(0);

        assert_eq!(atomic.compare_exchange(0, 1), Ok(0));
        assert_eq!(atomic.compare_exchange(0, 2), Err(1));
        assert_eq!(atomic.load(), 1);
    }

    // -----------------------------
    // High-contention concurrency
    // -----------------------------

    #[test]
    #[cfg_attr(miri, ignore)]
    fn test_heavy_contention_fetch_add() {
        let atomic = Arc::new(Atomic::new(0usize));
        let threads = 8;
        let iterations = 100_000;

        let mut handles = Vec::new();

        for _ in 0..threads {
            let a = Arc::clone(&atomic);
            handles.push(thread::spawn(move || {
                for _ in 0..iterations {
                    a.fetch_add(1);
                }
            }));
        }

        for h in handles {
            h.join().unwrap();
        }

        assert_eq!(atomic.load(), threads * iterations);
    }

    #[test]
    fn copy_and_callback_paths_serialize_wide_values() {
        let value = Atomic::new([0usize; 8]);
        let rounds = if cfg!(miri) { 8 } else { 10_000 };
        thread::scope(|scope| {
            scope.spawn(|| {
                for index in 1..=rounds {
                    value.swap_copy([index; 8]);
                }
            });
            scope.spawn(|| {
                for index in 1..=rounds {
                    value.with_mut(|words| words.fill(index));
                }
            });
            for _ in 0..2 {
                scope.spawn(|| {
                    for _ in 0..rounds {
                        let snapshot = value.load_copy();
                        assert!(snapshot.iter().all(|word| *word == snapshot[0]));
                    }
                });
            }
        });
        assert_eq!(value.into_inner(), [rounds; 8]);
    }

    #[test]
    fn test_concurrent_complex_type() {
        #[derive(Clone)]
        struct Task {
            count: usize,
            data: Vec<String>,
        }

        let atomic = Arc::new(Atomic::new(Task {
            count: 0,
            data: Vec::new(),
        }));

        let mut handles = Vec::new();

        for i in 0..5 {
            let a = Arc::clone(&atomic);
            handles.push(thread::spawn(move || {
                a.with_mut(|t| {
                    t.count += 1;
                    t.data.push(format!("t{}", i));
                });
            }));
        }

        for h in handles {
            h.join().unwrap();
        }

        let task = atomic.load();
        assert_eq!(task.count, 5);
        assert_eq!(task.data.len(), 5);
    }
}
