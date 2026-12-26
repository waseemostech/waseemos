//! Message deduplication utility.

use std::collections::HashMap;
use std::time::{Duration, Instant};

/// A time-based deduplication filter.
///
/// Records message IDs and rejects duplicates within a TTL window.
pub struct DedupFilter {
    seen: HashMap<String, Instant>,
    ttl: Duration,
}

impl DedupFilter {
    /// Create a new dedup filter with the given TTL.
    pub fn new(ttl: Duration) -> Self {
        Self {
            seen: HashMap::new(),
            ttl,
        }
    }

    /// Check if a message ID is a duplicate.
    /// Returns `true` if the ID was NOT seen before (i.e., it's new).
    /// Returns `false` if it's a duplicate within the TTL window.
    pub fn check(&mut self, id: &str) -> bool {
        self.cleanup();
        if self.seen.contains_key(id) {
            false
        } else {
            self.seen.insert(id.to_string(), Instant::now());
            true
        }
    }

    /// Remove expired entries.
    fn cleanup(&mut self) {
        let cutoff = Instant::now() - self.ttl;
        self.seen.retain(|_, ts| *ts > cutoff);
    }

    /// Number of entries currently tracked.
    pub fn len(&self) -> usize {
        self.seen.len()
    }

    /// Whether the filter is empty.
    pub fn is_empty(&self) -> bool {
        self.seen.is_empty()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn dedup_rejects_duplicate() {
        let mut filter = DedupFilter::new(Duration::from_secs(60));
        assert!(filter.check("msg-1"));
        assert!(!filter.check("msg-1")); // duplicate
        assert!(filter.check("msg-2")); // different ID
    }

    #[test]
    fn dedup_tracks_count() {
        let mut filter = DedupFilter::new(Duration::from_secs(60));
        filter.check("a");
        filter.check("b");
        filter.check("c");
        assert_eq!(filter.len(), 3);
    }
}
