//! Only the workbench that owns the two processes may route between them.
//! No query starts a helper or waits for its current bulk batch to finish.
use super::{IndexTimer, Models, embedding, foreground};
use anyhow::Result;
use std::{
    sync::Mutex,
    time::{Duration, Instant},
};

fn query_tokens(text: &str) -> usize {
    let mut n = 0;
    let mut in_word = false;
    for c in text.chars() {
        if ('\u{3400}'..='\u{9fff}').contains(&c) {
            n += 1;
            in_word = false;
        } else if c.is_alphanumeric() || c == '_' {
            if !in_word {
                n += 1;
                in_word = true;
            }
        } else {
            in_word = false;
        }
    }
    n
}

#[derive(Default)]
pub(crate) struct Router(Mutex<State>);

#[derive(Default)]
struct State {
    primary_busy: bool,
    helper: Option<(u32, u32, u16)>,
    cpu_busy: bool,
    last_query: Option<Instant>,
    querying: bool,
    queries: u64,
    query_ms: u64,
    reserve_denials: u64,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(crate) struct RouterMetrics {
    pub queries: u64,
    pub query_wait_ms: u64,
    pub reserve_denials: u64,
    pub cpu_reserved: bool,
}

impl State {
    fn reserved(&self, now: Instant) -> bool {
        self.querying
            || self
                .last_query
                .is_some_and(|t| now.saturating_duration_since(t) < Duration::from_millis(650))
    }

    fn choose(&mut self, now: Instant) -> Option<(u32, u32, u16)> {
        self.last_query = Some(now);
        if !self.primary_busy || self.cpu_busy || self.querying {
            return None;
        }
        let endpoint = self.helper?;
        self.querying = true;
        Some(endpoint)
    }
}

impl Router {
    pub fn primary(&self, active: bool) {
        self.0.lock().unwrap().primary_busy = active;
    }

    // Publish only an already verified process. Claim the CPU under the same
    // short lock as a query, then release it before SQLite or model I/O.
    pub fn claim_bulk(&self, primary: u32, child: u32, port: u16) -> bool {
        let mut state = self.0.lock().unwrap();
        state.helper = Some((primary, child, port));
        if state.reserved(Instant::now()) {
            state.reserve_denials = state.reserve_denials.saturating_add(1);
            return false;
        }
        state.cpu_busy = true;
        true
    }

    pub fn complete(&self) {
        self.0.lock().unwrap().cpu_busy = false;
    }

    pub fn retire(&self) -> bool {
        let mut state = self.0.lock().unwrap();
        if state.querying {
            return false;
        }
        state.helper = None;
        true
    }

    pub fn reset(&self) {
        *self.0.lock().unwrap() = State::default();
    }

    pub fn metrics(&self) -> RouterMetrics {
        let state = self.0.lock().unwrap();
        RouterMetrics {
            queries: state.queries,
            query_wait_ms: state.query_ms,
            reserve_denials: state.reserve_denials,
            cpu_reserved: state.helper.is_some() && state.reserved(Instant::now()),
        }
    }

    fn record_query(&self, elapsed: Duration) {
        let mut state = self.0.lock().unwrap();
        state.queries = state.queries.saturating_add(1);
        state.query_ms = state.query_ms.saturating_add(elapsed.as_millis() as u64);
    }

    pub fn encode(
        &self,
        models: &Mutex<Models>,
        primary: u16,
        text: &str,
    ) -> Result<embedding::Unit> {
        let mut timer = IndexTimer::start();
        let managed = models
            .try_lock()
            .ok()
            .and_then(|mut host| host.managed_embed_port());
        let endpoint = if managed == Some(primary) {
            self.0.lock().unwrap().choose(Instant::now())
        } else {
            None
        };
        let mut lane = "primary";
        if let Some((pid, child, port)) = endpoint {
            let valid = models
                .try_lock()
                .is_ok_and(|mut m| m.helper_matches(pid, child, port));
            if valid {
                timer.record("query.route", "cpu", 1, 0);
                let started = Instant::now();
                let result = embedding::encode(
                    &embedding::client_with_timeout(Duration::from_millis(180)),
                    port,
                    &[text],
                );
                self.record_query(started.elapsed());
                self.0.lock().unwrap().querying = false;
                if let Ok(mut values) = result {
                    timer.record("query.encode", "cpu", 1, text.len());
                    timer.record("query.tokens", "cpu", query_tokens(text), 0);
                    return Ok(values.remove(0));
                }
                timer.record("query.failed", "cpu", 1, 0);
            } else {
                self.0.lock().unwrap().querying = false;
            }
            lane = "fallback";
        }
        let _guard = foreground();
        timer.record("query.route", lane, 1, 0);
        let started = Instant::now();
        let result = embedding::encode(&embedding::client(5), primary, &[text]);
        self.record_query(started.elapsed());
        let mut values = result?;
        timer.record("query.encode", lane, 1, text.len());
        timer.record("query.tokens", lane, query_tokens(text), 0);
        Ok(values.remove(0))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn prefer_an_idle_validated_helper_only_during_primary_work() {
        let now = Instant::now();
        let mut state = State::default();
        assert!(state.choose(now).is_none());
        state.primary_busy = true;
        assert!(state.choose(now).is_none());
        state.helper = Some((1, 2, 3));
        state.cpu_busy = true;
        assert!(state.choose(now).is_none());
        state.cpu_busy = false;
        assert_eq!(state.choose(now), Some((1, 2, 3)));
        assert!(state.choose(now).is_none());
        assert!(state.reserved(now + Duration::from_secs(2)));
        state.querying = false;
        assert!(state.reserved(now + Duration::from_millis(260)));
        assert!(!state.reserved(now + Duration::from_secs(1)));
        state.primary_busy = false;
        assert!(state.choose(now).is_none());
    }
}

#[cfg(test)]
mod ownership {
    use super::*;
    #[test]
    fn no_stale_endpoint_after_shutdown_or_project_switch() {
        let router = Router::default();
        router.primary(true);
        assert!(router.claim_bulk(1, 2, 3));
        router.complete();
        assert_eq!(
            router.0.lock().unwrap().choose(Instant::now()),
            Some((1, 2, 3))
        );
        assert!(!router.retire());
        assert!(!router.claim_bulk(1, 2, 3));
        router.reset();
        assert!(router.retire());
        router.primary(true);
        assert!(router.0.lock().unwrap().choose(Instant::now()).is_none());
    }
}
