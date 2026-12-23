//! Cooldown so one physical gesture cannot fire twice.

use std::collections::HashMap;
use std::time::{Duration, Instant};

/// Per-key cooldown.
#[derive(Debug)]
pub struct Debounce {
    window: Duration,
    last: HashMap<String, Instant>,
}

impl Debounce {
    /// Create a cooldown of `window`.
    #[must_use]
    pub fn new(window: Duration) -> Self {
        Self {
            window,
            last: HashMap::new(),
        }
    }

    /// Return whether `key` may fire at `now`.
    pub fn allow(&mut self, key: &str, now: Instant) -> bool {
        if let Some(previous) = self.last.get(key) {
            if now.saturating_duration_since(*previous) < self.window {
                return false;
            }
        }
        self.last.insert(key.to_owned(), now);
        true
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn suppresses_a_repeat_inside_the_window() {
        let start = Instant::now();
        let mut debounce = Debounce::new(Duration::from_millis(400));
        assert!(debounce.allow("hotkey", start));
        assert!(!debounce.allow("hotkey", start + Duration::from_millis(100)));
        assert!(debounce.allow("hotkey", start + Duration::from_millis(400)));
        assert!(debounce.allow("other", start + Duration::from_millis(100)));
    }
}
