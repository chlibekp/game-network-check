//! Sequence tracking, jitter estimation and loss-burst analysis shared by client and server.

/// Tracks received sequence numbers: unique count, duplicates, reordering.
#[derive(Default, Clone)]
pub struct SeqTracker {
    bits: Vec<u64>,
    pub received: u64,
    pub duplicates: u64,
    pub out_of_order: u64,
    pub max_seq: Option<u32>,
}

pub enum SeqEvent {
    New,
    Late,
    Duplicate,
}

impl SeqTracker {
    pub fn record(&mut self, seq: u32) -> SeqEvent {
        let idx = seq as usize / 64;
        if idx >= self.bits.len() {
            self.bits.resize(idx + 1, 0);
        }
        let mask = 1u64 << (seq % 64);
        if self.bits[idx] & mask != 0 {
            self.duplicates += 1;
            return SeqEvent::Duplicate;
        }
        self.bits[idx] |= mask;
        self.received += 1;
        match self.max_seq {
            Some(m) if seq < m => {
                self.out_of_order += 1;
                SeqEvent::Late
            }
            _ => {
                self.max_seq = Some(seq);
                SeqEvent::New
            }
        }
    }

    pub fn has(&self, seq: u32) -> bool {
        let idx = seq as usize / 64;
        idx < self.bits.len() && self.bits[idx] & (1u64 << (seq % 64)) != 0
    }

    /// Analyse losses among sequence numbers `0..expected`.
    pub fn loss_runs(&self, expected: u32) -> LossRuns {
        let mut r = LossRuns::default();
        let mut run = 0u32;
        for s in 0..expected {
            if self.has(s) {
                if run > 0 {
                    r.push(run);
                    run = 0;
                }
            } else {
                run += 1;
                r.lost += 1;
            }
        }
        if run > 0 {
            r.push(run);
        }
        r
    }
}

#[derive(Default, Clone, Debug, serde::Serialize)]
pub struct LossRuns {
    pub lost: u32,
    pub events: u32,
    pub max_burst: u32,
    pub single: u32,
}

impl LossRuns {
    fn push(&mut self, run: u32) {
        self.events += 1;
        self.max_burst = self.max_burst.max(run);
        if run == 1 {
            self.single += 1;
        }
    }
    pub fn avg_burst(&self) -> f64 {
        if self.events == 0 { 0.0 } else { self.lost as f64 / self.events as f64 }
    }
}

/// RFC 3550 interarrival jitter estimator. Works with unsynchronised clocks because only
/// differences in transit time are used.
#[derive(Default, Clone)]
pub struct Jitter {
    last_transit: Option<i64>,
    pub value_us: f64,
}

impl Jitter {
    pub fn update(&mut self, sent_us: u64, recv_us: u64) {
        let transit = recv_us as i64 - sent_us as i64;
        if let Some(prev) = self.last_transit {
            let d = (transit - prev).abs() as f64;
            self.value_us += (d - self.value_us) / 16.0;
        }
        self.last_transit = Some(transit);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn tracker_counts() {
        let mut t = SeqTracker::default();
        for s in [0, 1, 2, 4, 3, 3, 7, 8] {
            t.record(s);
        }
        assert_eq!(t.received, 7);
        assert_eq!(t.duplicates, 1);
        assert_eq!(t.out_of_order, 1);
        let r = t.loss_runs(10);
        assert_eq!(r.lost, 3); // 5, 6, 9
        assert_eq!(r.events, 2);
        assert_eq!(r.max_burst, 2);
        assert_eq!(r.single, 1);
    }

    #[test]
    fn jitter_constant_delay_is_zero() {
        let mut j = Jitter::default();
        for i in 0..100u64 {
            j.update(i * 1000, i * 1000 + 5000);
        }
        assert!(j.value_us < 1e-6);
    }
}
