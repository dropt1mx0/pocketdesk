use std::collections::{HashMap, VecDeque};
use std::time::{Duration, Instant};
use thiserror::Error;

#[derive(Debug, Error)]
pub enum RateLimitError {
    #[error("too many failed authentication attempts; retry in {retry_after_secs}s")]
    LockedOut { retry_after_secs: u64 },
}

struct Bucket {
    failures: VecDeque<Instant>,
    strikes: u32,
    locked_until: Option<Instant>,
}

pub struct RateLimiter {
    window: Duration,
    max_attempts: usize,
    base_lockout: Duration,
    buckets: HashMap<String, Bucket>,
}

impl RateLimiter {
    pub fn new(window: Duration, max_attempts: usize, base_lockout: Duration) -> Self {
        Self {
            window,
            max_attempts,
            base_lockout,
            buckets: HashMap::new(),
        }
    }

    pub fn check(&mut self, key: &str) -> Result<(), RateLimitError> {
        let now = Instant::now();
        if let Some(b) = self.buckets.get_mut(key) {
            if let Some(until) = b.locked_until {
                if now < until {
                    let secs = (until - now).as_secs().max(1);
                    return Err(RateLimitError::LockedOut {
                        retry_after_secs: secs,
                    });
                }
                b.locked_until = None;
            }
            while let Some(&front) = b.failures.front() {
                if now.duration_since(front) > self.window {
                    b.failures.pop_front();
                } else {
                    break;
                }
            }
        }
        Ok(())
    }

    pub fn record_failure(&mut self, key: &str) -> Option<u64> {
        let now = Instant::now();
        let b = self.buckets.entry(key.to_string()).or_insert_with(|| Bucket {
            failures: VecDeque::new(),
            strikes: 0,
            locked_until: None,
        });
        while let Some(&front) = b.failures.front() {
            if now.duration_since(front) > self.window {
                b.failures.pop_front();
            } else {
                break;
            }
        }
        b.failures.push_back(now);
        if b.failures.len() >= self.max_attempts {
            b.strikes = b.strikes.saturating_add(1);
            let mult = 2u32.saturating_pow((b.strikes - 1).min(5));
            let lock_dur = (self.base_lockout * mult).min(Duration::from_secs(900));
            b.locked_until = Some(now + lock_dur);
            b.failures.clear();
            return Some(lock_dur.as_secs().max(1));
        }
        None
    }

    pub fn record_success(&mut self, key: &str) {
        self.buckets.remove(key);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn triggers_exponential_lockout_on_bruteforce() {
        let mut rl = RateLimiter::new(Duration::from_secs(60), 3, Duration::from_secs(30));
        assert!(rl.check("10.0.0.5").is_ok());
        assert_eq!(rl.record_failure("10.0.0.5"), None);
        assert_eq!(rl.record_failure("10.0.0.5"), None);
        assert_eq!(rl.record_failure("10.0.0.5"), Some(30));
        assert!(matches!(
            rl.check("10.0.0.5"),
            Err(RateLimitError::LockedOut { .. })
        ));
    }
}
