use std::sync::OnceLock;
use std::time::Instant;

#[derive(Clone, Copy)]
pub(crate) enum Clock {
    Instant,
    #[cfg(target_arch = "x86_64")]
    Tsc {
        micros_per_tick: f64,
    },
}

impl Clock {
    pub(crate) fn calibrated() -> Self {
        static CLOCK: OnceLock<Clock> = OnceLock::new();
        *CLOCK.get_or_init(|| {
            #[cfg(target_arch = "x86_64")]
            if let Some(micros_per_tick) = tsc::calibrate() {
                eprintln!("Same-thread latency clock: invariant TSC");
                return Self::Tsc { micros_per_tick };
            }
            eprintln!("Same-thread latency clock: Instant");
            Self::Instant
        })
    }

    #[inline]
    pub(crate) fn sample(self, samples: &mut Vec<u64>, operation: impl FnOnce()) {
        match self {
            Self::Instant => {
                let start = Instant::now();
                operation();
                samples.push(start.elapsed().as_nanos() as u64);
            }
            #[cfg(target_arch = "x86_64")]
            Self::Tsc { .. } => {
                let (start, cpu) = tsc::read();
                operation();
                let (end, end_cpu) = tsc::read();
                if cpu == end_cpu && end >= start {
                    samples.push(end - start);
                }
            }
        }
    }

    pub(crate) fn p99_micros(self, mut samples: Vec<u64>) -> f64 {
        assert!(!samples.is_empty(), "no valid latency samples");
        let percentile = samples.len() - samples.len() / 100 - 1;
        let (_, sample, _) = samples.select_nth_unstable(percentile);
        let scale = match self {
            Self::Instant => 0.001,
            #[cfg(target_arch = "x86_64")]
            Self::Tsc { micros_per_tick } => micros_per_tick,
        };
        *sample as f64 * scale
    }
}

#[cfg(target_arch = "x86_64")]
mod tsc {
    use std::arch::x86_64::{__cpuid, __rdtscp, _mm_lfence};
    use std::sync::atomic::{Ordering, compiler_fence};
    use std::time::{Duration, Instant};

    pub(super) fn calibrate() -> Option<f64> {
        const EXTENDED: u32 = 0x8000_0000;
        const RDTSCP: u32 = 1 << 27;
        const INVARIANT_TSC: u32 = 1 << 8;
        if __cpuid(EXTENDED).eax < EXTENDED + 7
            || __cpuid(EXTENDED + 1).edx & RDTSCP == 0
            || __cpuid(EXTENDED + 7).edx & INVARIANT_TSC == 0
        {
            return None;
        }
        let mut rates = Vec::with_capacity(7);
        for _ in 0..7 {
            let start = Instant::now();
            let (ticks, cpu) = read();
            // Sleeping can migrate the calibration thread on every interval.
            while start.elapsed() < Duration::from_millis(4) {
                std::hint::spin_loop();
            }
            let (end, end_cpu) = read();
            let micros = start.elapsed().as_secs_f64() * 1e6;
            if cpu == end_cpu && end > ticks {
                rates.push(micros / (end - ticks) as f64);
            }
        }
        if rates.len() < 3 {
            return None;
        }
        rates.sort_unstable_by(f64::total_cmp);
        let median = rates[rates.len() / 2];
        (rates[rates.len() - 1] <= rates[0] * 1.01).then_some(median)
    }

    #[inline]
    pub(super) fn read() -> (u64, u32) {
        let mut cpu = 0;
        // Calibration checks RDTSCP support before any sample can use this path.
        // The fences keep the sampled operation between the timestamp reads.
        compiler_fence(Ordering::SeqCst);
        let ticks = unsafe {
            _mm_lfence();
            let ticks = __rdtscp(&mut cpu);
            _mm_lfence();
            ticks
        };
        compiler_fence(Ordering::SeqCst);
        (ticks, cpu)
    }
}
