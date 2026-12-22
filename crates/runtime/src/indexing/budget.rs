//! Per worker, per input kind. All observations are HTTP wall time, excluding
//! SQLite and queueing. Server token usage calibrates future UTF-8 estimates.
use std::{collections::HashMap, time::Duration};

#[derive(Clone, Copy, Debug)]
pub(super) enum Policy {
    Scheduled,
    #[cfg(test)]
    Interactive,
    Legacy,
    Time,
    #[cfg(test)]
    Fixed(usize),
}

impl Policy {
    pub fn configured() -> Self {
        match std::env::var("MEMORA_INDEX_BATCH").as_deref() {
            Ok("time") => Self::Time,
            Ok("legacy") => Self::Legacy,
            _ => Self::Scheduled,
        }
    }
}

#[derive(Default)]
struct Rate {
    samples: usize,
    tokens_per_byte: f64,
    ms_per_token: f64,
    overhead: f64,
    error: f64,
    last: Option<(f64, f64)>,
}

impl Rate {
    fn observe(&mut self, bytes: usize, usage: Option<usize>, ms: f64) {
        let density = usage.map_or_else(
            || self.tokens_per_byte.max(0.25),
            |v| v as f64 / bytes.max(1) as f64,
        );
        let tokens = (bytes as f64 * density).max(1.);
        if self.samples == 0 {
            self.tokens_per_byte = density;
            self.overhead = 3.0_f64.min(ms / 2.);
            self.ms_per_token = (ms - self.overhead) / tokens;
        } else {
            let prediction = self.predict(bytes);
            self.error = 0.75 * self.error + 0.25 * (ms - prediction).abs();
            // Estimate the intercept only when consecutive sizes differ enough.
            if let Some((n, t)) = self.last
                && (tokens - n).abs() > n.max(tokens) * 0.3
            {
                let intercept = (t * tokens - ms * n) / (tokens - n);
                self.overhead = 0.85 * self.overhead + 0.15 * intercept.clamp(0., ms.min(t) * 0.6);
            }
            self.tokens_per_byte = 0.75 * self.tokens_per_byte + 0.25 * density;
            let slope = (ms - self.overhead).max(0.1) / tokens;
            let weight = if slope > self.ms_per_token { 0.5 } else { 0.2 };
            self.ms_per_token += weight * (slope - self.ms_per_token);
        }
        self.last = Some((tokens, ms));
        self.samples += 1;
    }

    fn predict(&self, bytes: usize) -> f64 {
        self.overhead + bytes as f64 * self.tokens_per_byte * self.ms_per_token
    }
}

pub(super) struct Budget {
    policy: Policy,
    parallel: bool,
    helper: bool,
    count: usize,
    bytes: usize,
    rates: HashMap<&'static str, Rate>,
}

#[derive(Clone, Copy, Debug)]
pub(super) struct Plan {
    pub count: usize,
    pub bytes: usize,
    pub target_ms: Option<u64>,
}

impl Budget {
    pub fn new(policy: Policy, parallel: bool, helper: bool) -> Self {
        Self {
            policy,
            parallel,
            helper,
            count: if parallel || helper { 32 } else { 4 },
            bytes: 3000,
            rates: HashMap::new(),
        }
    }
    pub fn scheduled(&self) -> bool {
        #[cfg(test)]
        if matches!(self.policy, Policy::Interactive) {
            return true;
        }
        matches!(self.policy, Policy::Scheduled)
    }
    // A foreground request cannot preempt a submitted batch. Bound the next
    // dispatch using the measured cost of this input kind, while preserving
    // the configured token and context limits and the idle throughput policy.
    #[cfg(test)]
    pub fn interactive_limit(
        &self,
        kind: &str,
        duration: Duration,
        recent: bool,
    ) -> Option<(u64, usize)> {
        if !recent || self.helper || !matches!(self.policy, Policy::Interactive) {
            return None;
        }
        let ms = duration.as_millis().min(60) as u64;
        Some((ms, self.bytes_for(kind, ms)))
    }
    fn bytes_for(&self, kind: &str, ms: u64) -> usize {
        let Some(rate) = self.rates.get(kind) else {
            return 192;
        };
        let available = (ms as f64 - rate.overhead - rate.error.min(ms as f64 * 0.25)).max(0.);
        let cost = rate.ms_per_token * rate.tokens_per_byte;
        (available / cost.max(0.001)).clamp(1., 3000.) as usize
    }
    pub fn plan(&self, kind: &str, interactive: bool) -> Plan {
        let mut plan = Plan {
            count: self.count,
            bytes: self.bytes,
            target_ms: None,
        };
        match self.policy {
            Policy::Legacy | Policy::Scheduled => {}
            #[cfg(test)]
            Policy::Interactive => {}
            #[cfg(test)]
            Policy::Fixed(bytes) => plan.bytes = bytes,
            Policy::Time => {
                let ms = if interactive { 60 } else { 150 };
                plan.target_ms = Some(ms);
                plan.bytes = self.bytes_for(kind, ms);
            }
        }
        plan
    }
    pub fn predict(&self, kind: &str, bytes: usize) -> Option<f64> {
        self.rates.get(kind).map(|rate| rate.predict(bytes))
    }
    pub fn observe(
        &mut self,
        kind: &'static str,
        bytes: usize,
        usage: Option<usize>,
        elapsed: Duration,
    ) {
        self.rates
            .entry(kind)
            .or_default()
            .observe(bytes, usage, elapsed.as_secs_f64() * 1000.);
        if matches!(self.policy, Policy::Legacy) && !self.helper {
            if self.parallel {
                self.bytes = match elapsed.as_millis() {
                    0..=80 => (self.bytes + 256).min(3000),
                    150.. => (self.bytes * 3 / 4).max(768),
                    _ => self.bytes,
                };
            } else {
                self.count = super::next_batch(self.count, elapsed);
            }
        }
    }
    pub fn backoff(&mut self) {
        self.count = (self.count / 2).max(1);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn calibrated_cost_tracks_kind_and_recent_queries_without_exceeding_limits() {
        let mut b = Budget::new(Policy::Time, true, false);
        assert_eq!(b.plan("brief", true).bytes, 192);
        b.observe("brief", 384, Some(96), Duration::from_millis(100));
        let interactive = b.plan("brief", true);
        assert!(interactive.bytes < 384);
        assert!(b.plan("brief", false).bytes > 384);
        assert_eq!(b.plan("module", true).bytes, 192);
        assert_eq!(b.predict("brief", 384), Some(100.));
        b.observe("brief", 384, Some(96), Duration::from_millis(320));
        assert!(b.plan("brief", true).bytes < interactive.bytes);
        for _ in 0..50 {
            b.observe("module", 1024, None, Duration::from_micros(300));
        }
        assert_eq!(b.plan("module", false).bytes, 3000);
        assert_eq!(b.plan("module", false).count, 32);
        assert_eq!(b.plan("body", true).bytes, 192);
    }

    #[test]
    fn interactive_limit_respects_policy_channel_and_shorter_budgets() {
        let normal = Duration::from_millis(250);
        let mut b = Budget::new(Policy::Interactive, true, false);
        assert!(b.scheduled());
        assert_eq!(b.interactive_limit("module", normal, false), None);
        for budget in [
            Budget::new(Policy::Scheduled, true, false),
            Budget::new(Policy::Interactive, true, true),
        ] {
            assert_eq!(budget.interactive_limit("module", normal, true), None);
        }
        assert_eq!(b.interactive_limit("module", normal, true), Some((60, 192)));
        b.observe("brief", 1024, Some(256), Duration::from_millis(100));
        let (ms, bytes) = b.interactive_limit("brief", normal, true).unwrap();
        assert_eq!(ms, 60);
        assert!((192..1024).contains(&bytes));
        let short = b
            .interactive_limit("brief", Duration::from_millis(20), true)
            .unwrap();
        assert_eq!(short.0, 20);
        assert!(short.1 < bytes);
        assert_eq!(b.interactive_limit("module", normal, true), Some((60, 192)));
    }

    #[test]
    fn legacy_feedback_remains_available() {
        let mut b = Budget::new(Policy::Legacy, true, false);
        for _ in 0..30 {
            b.observe("brief", 1500, None, Duration::from_millis(400));
        }
        assert_eq!(b.plan("brief", true).bytes, 768);
        b.observe("brief", 600, None, Duration::from_millis(50));
        assert_eq!(b.plan("brief", true).bytes, 1024);
        assert_eq!(b.plan("brief", true).target_ms, None);
        let mut serial = Budget::new(Policy::Legacy, false, false);
        serial.observe("module", 1000, None, Duration::from_millis(350));
        assert_eq!(serial.plan("brief", true).count, 2);
    }
}
