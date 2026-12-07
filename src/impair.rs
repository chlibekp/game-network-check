//! Network impairment emulation (netem-like) used by `gnc server --impair` and `gnc local`.
//! Lets you verify the tool and learn what each problem looks like in the report.

use crate::util::Rng;
use std::time::Duration;

#[derive(Clone, Debug, Default, PartialEq)]
pub struct Impairment {
    /// Packet loss probability (0..1), applied in each direction.
    pub loss: f64,
    /// Mean length of loss bursts (Gilbert-Elliott). 1 = independent random loss.
    pub burst: f64,
    pub delay_ms: f64,
    pub jitter_ms: f64,
    pub duplicate: f64,
    /// Probability that a packet skips the queue and may overtake earlier ones.
    pub reorder: f64,
    /// Periodic latency spike: every `spike_every_s` seconds add `spike_ms` for 300 ms.
    pub spike_every_s: f64,
    pub spike_ms: f64,
}

impl Impairment {
    pub fn is_none(&self) -> bool {
        self.loss == 0.0
            && self.delay_ms == 0.0
            && self.jitter_ms == 0.0
            && self.duplicate == 0.0
            && self.spike_ms == 0.0
            && self.reorder == 0.0
    }

    /// Parse e.g. `loss=2%,burst=3,delay=30ms,jitter=5ms,dup=0.1%,spike=200ms/10s`.
    pub fn parse(s: &str) -> Result<Self, String> {
        let mut imp = Impairment { burst: 1.0, ..Default::default() };
        for part in s.split(',').map(str::trim).filter(|p| !p.is_empty()) {
            let (k, v) = part.split_once('=').ok_or_else(|| format!("expected key=value, got '{part}'"))?;
            let pct = |v: &str| -> Result<f64, String> {
                let n: f64 = v.trim_end_matches('%').parse().map_err(|_| format!("bad percentage '{v}'"))?;
                Ok((n / 100.0).clamp(0.0, 1.0))
            };
            let ms = |v: &str| -> Result<f64, String> {
                let spec =
                    if v.chars().all(|c| c.is_ascii_digit() || c == '.') { format!("{v}ms") } else { v.to_string() };
                crate::util::parse_duration(&spec).map(|d| d.as_secs_f64() * 1000.0)
            };
            match k.trim().to_ascii_lowercase().as_str() {
                "loss" => imp.loss = pct(v)?,
                "burst" => imp.burst = v.parse::<f64>().map_err(|_| format!("bad burst '{v}'"))?.max(1.0),
                "delay" | "latency" => imp.delay_ms = ms(v)?,
                "jitter" => imp.jitter_ms = ms(v)?,
                "dup" | "duplicate" => imp.duplicate = pct(v)?,
                "reorder" => imp.reorder = pct(v)?,
                "spike" => {
                    let (a, b) = v.split_once('/').ok_or("spike format: <ms>/<interval>, e.g. spike=200ms/10s")?;
                    imp.spike_ms = ms(a)?;
                    imp.spike_every_s = crate::util::parse_duration(b)?.as_secs_f64();
                }
                other => {
                    return Err(format!(
                        "unknown impairment '{other}' (use loss, burst, delay, jitter, dup, reorder, spike)"
                    ));
                }
            }
        }
        Ok(imp)
    }

    pub fn describe(&self) -> String {
        if self.is_none() {
            return String::new();
        }
        let mut parts = Vec::new();
        if self.loss > 0.0 {
            if self.burst > 1.0 {
                parts.push(format!("loss {:.2}% (bursts of ~{:.1})", self.loss * 100.0, self.burst));
            } else {
                parts.push(format!("loss {:.2}%", self.loss * 100.0));
            }
        }
        if self.delay_ms > 0.0 {
            parts.push(format!("delay {:.0} ms", self.delay_ms));
        }
        if self.jitter_ms > 0.0 {
            parts.push(format!("jitter ±{:.0} ms", self.jitter_ms));
        }
        if self.duplicate > 0.0 {
            parts.push(format!("dup {:.2}%", self.duplicate * 100.0));
        }
        if self.reorder > 0.0 {
            parts.push(format!("reorder {:.2}%", self.reorder * 100.0));
        }
        if self.spike_ms > 0.0 {
            parts.push(format!("+{:.0} ms spike every {:.0}s", self.spike_ms, self.spike_every_s));
        }
        parts.join(", ")
    }
}

/// Per-direction impairment state.
pub struct Impairer {
    cfg: Impairment,
    rng: Rng,
    bad: bool,
    start_us: u64,
    /// Release time of the previous packet: jitter delays packets but keeps them in order
    /// (like a real queue), unless `reorder` lets one overtake.
    last_release_us: u64,
}

pub enum Verdict {
    Drop,
    /// Deliver after the given delay; `true` = also deliver a duplicate.
    Deliver(Duration, bool),
    /// Deliver after the given delay, overtaking packets queued before it.
    Overtake(Duration),
}

impl Impairer {
    pub fn new(cfg: Impairment, seed: u64) -> Self {
        Impairer { cfg, rng: Rng::new(seed), bad: false, start_us: crate::util::now_us(), last_release_us: 0 }
    }

    pub fn active(&self) -> bool {
        !self.cfg.is_none()
    }

    pub fn decide(&mut self) -> Verdict {
        let c = &self.cfg;
        // Gilbert-Elliott two-state loss model with mean burst length `burst`.
        let drop = if c.loss <= 0.0 {
            false
        } else if c.burst <= 1.0 {
            self.rng.chance(c.loss)
        } else {
            if self.bad {
                if self.rng.chance(1.0 / c.burst) {
                    self.bad = false;
                }
            } else if self.rng.chance(c.loss / (c.burst * (1.0 - c.loss).max(1e-6))) {
                self.bad = true;
            }
            self.bad
        };
        if drop {
            return Verdict::Drop;
        }
        // Queueing delay is one-sided: an exponential tail on top of the base delay.
        let mut d = c.delay_ms;
        if c.jitter_ms > 0.0 {
            d += -self.rng.f64().max(1e-12).ln() * c.jitter_ms;
        }
        if c.spike_ms > 0.0 && c.spike_every_s > 0.0 {
            let t = (crate::util::now_us() - self.start_us) as f64 / 1e6;
            if t % c.spike_every_s < 0.3 && t > 1.0 {
                d += c.spike_ms;
            }
        }
        let dup = self.rng.chance(c.duplicate);
        let now = crate::util::now_us();
        let mut release = now + (d.max(0.0) * 1000.0) as u64;
        if self.rng.chance(c.reorder) {
            return Verdict::Overtake(Duration::from_micros((c.delay_ms.max(0.0) * 500.0) as u64));
        } else {
            release = release.max(self.last_release_us);
            self.last_release_us = release;
        }
        Verdict::Deliver(Duration::from_micros(release - now), dup)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parse_full() {
        let i = Impairment::parse("loss=2%,burst=3,delay=30ms,jitter=5,dup=0.5%,reorder=1%,spike=200ms/10s").unwrap();
        assert!((i.loss - 0.02).abs() < 1e-9);
        assert_eq!(i.burst, 3.0);
        assert_eq!(i.delay_ms, 30.0);
        assert_eq!(i.jitter_ms, 5.0);
        assert!((i.duplicate - 0.005).abs() < 1e-9);
        assert_eq!(i.spike_ms, 200.0);
        assert_eq!(i.spike_every_s, 10.0);
        assert!(Impairment::parse("foo=1").is_err());
    }

    #[test]
    fn gilbert_elliott_mean_loss() {
        let cfg = Impairment::parse("loss=5%,burst=4").unwrap();
        let mut im = Impairer::new(cfg, 7);
        let n = 200_000;
        let lost = (0..n).filter(|_| matches!(im.decide(), Verdict::Drop)).count();
        let rate = lost as f64 / n as f64;
        assert!((rate - 0.05).abs() < 0.01, "rate {rate}");
    }
}
