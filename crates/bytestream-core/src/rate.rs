//! Bandwidth limiting and speed measurement.

use std::{
    sync::{
        Mutex,
        atomic::{AtomicU64, Ordering},
    },
    time::Duration,
};

use tokio::time::Instant;

/// How far a limiter may lag behind before unused bandwidth is forfeited.
///
/// Without this allowance the scheduling jitter of the operating system would
/// add up and the real speed would stay noticeably below the limit.
const BURST: Duration = Duration::from_millis(200);

/// A bandwidth limit shared by any number of simultaneous transfers.
///
/// Instead of filling a bucket in the background, the limiter reserves a slot
/// on a virtual time line for each block: a block of `n` bytes occupies the
/// line for `n / limit` seconds and its sender sleeps until its slot begins.
pub struct RateLimiter {
    /// Bytes per second; 0 means unlimited.
    limit: AtomicU64,
    /// End of the last reserved slot.
    next_slot: Mutex<Option<Instant>>,
}

impl RateLimiter {
    /// Creates a limiter; `0` disables limiting.
    pub fn new(bytes_per_second: u64) -> Self {
        Self { limit: AtomicU64::new(bytes_per_second), next_slot: Mutex::new(None) }
    }

    /// Changes the limit; running transfers follow immediately.
    pub fn set_limit(&self, bytes_per_second: u64) {
        self.limit.store(bytes_per_second, Ordering::Relaxed);
        // Forget reservations made with the old (possibly very low) limit.
        *self.next_slot.lock().unwrap() = None;
    }

    /// Waits until `bytes` more bytes may be transferred.
    pub async fn acquire(&self, bytes: usize) {
        let limit = self.limit.load(Ordering::Relaxed);
        if limit == 0 {
            return;
        }
        let start = {
            let now = Instant::now();
            let mut next = self.next_slot.lock().unwrap();
            let earliest = now.checked_sub(BURST).unwrap_or(now);
            let start = next.map_or(now, |slot| slot.max(earliest));
            *next = Some(start + Duration::from_secs_f64(bytes as f64 / limit as f64));
            start
        };
        tokio::time::sleep_until(start).await;
    }
}

/// Calculates a smoothed speed from a growing byte counter.
#[derive(Debug, Default)]
pub struct SpeedMeter {
    last: Option<(Instant, u64)>,
    speed: f64,
}

impl SpeedMeter {
    /// Feeds the current counter value and returns bytes per second.
    pub fn update(&mut self, total: u64) -> u64 {
        let now = Instant::now();
        if let Some((time, previous)) = self.last {
            let seconds = now.duration_since(time).as_secs_f64();
            // Very short intervals would produce wild spikes.
            if seconds < 0.05 {
                return self.speed as u64;
            }
            let current = total.saturating_sub(previous) as f64 / seconds;
            // Exponential smoothing: 30 % new value, 70 % history.
            self.speed = if self.speed == 0.0 { current } else { self.speed * 0.7 + current * 0.3 };
        }
        self.last = Some((now, total));
        self.speed as u64
    }

    /// Forgets the history, e.g. after a pause.
    pub fn reset(&mut self) {
        *self = Self::default();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn limiter_enforces_the_configured_speed() {
        let limiter = RateLimiter::new(100_000);
        let start = Instant::now();
        // 6 blocks of 10 kB at 100 kB/s: the sixth starts after 0.5 s.
        for _ in 0..6 {
            limiter.acquire(10_000).await;
        }
        let elapsed = start.elapsed().as_secs_f64();
        assert!((0.45..1.0).contains(&elapsed), "took {elapsed}");
    }

    #[tokio::test]
    async fn zero_means_unlimited() {
        let limiter = RateLimiter::new(0);
        let start = Instant::now();
        for _ in 0..1000 {
            limiter.acquire(1_000_000).await;
        }
        assert!(start.elapsed() < Duration::from_millis(200));
    }
}
