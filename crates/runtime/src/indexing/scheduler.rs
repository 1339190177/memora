//! One scheduler per physical inference lane, shared across worktrees. A caller
//! may abandon its reply. Only the HTTP worker owns the non-cloneable permit.
use anyhow::{Result, ensure};
use std::{
    collections::BTreeSet,
    sync::{
        Arc, Condvar, Mutex,
        atomic::{AtomicBool, Ordering},
    },
    time::{Duration, Instant},
};

const MAX_WAITING: usize = 32;
type Ticket = (Instant, u64);

// A new launch on the same port must not inherit old completions or failures.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(super) struct Endpoint {
    pub launch: u64,
    pub pid: u32,
    pub port: u16,
}

#[derive(Default)]
struct State {
    endpoint: Endpoint,
    busy: bool,
    blocked: bool,
    blocked_until: Option<Instant>,
    probe_failures: u32,
    epoch: u64,
    sequence: u64,
    waiting: BTreeSet<Ticket>,
}

fn unmanaged_backoff(failures: u32) -> Duration {
    let start = if cfg!(test) {
        Duration::from_millis(40)
    } else {
        Duration::from_secs(10)
    };
    let cap = if cfg!(test) {
        Duration::from_millis(160)
    } else {
        Duration::from_secs(60)
    };
    start
        .saturating_mul(1u32 << failures.saturating_sub(1).min(3))
        .min(cap)
}

fn probe_ready(state: &State) -> bool {
    state.blocked
        && state
            .blocked_until
            .is_some_and(|until| Instant::now() >= until)
}

#[derive(Default)]
pub(super) struct Scheduler {
    state: Mutex<State>,
    changed: Condvar,
}

#[must_use]
pub(super) struct Permit {
    lane: Arc<Scheduler>,
    epoch: u64,
    port: u16,
    uncertain: bool,
}

impl Permit {
    pub fn infer(
        mut self,
        client: &memora_model::Client,
        texts: &[&str],
    ) -> Result<(Vec<memora_model::Unit>, Option<usize>)> {
        ensure!(self.lane.current(self.epoch), "embedding endpoint replaced");
        // The managed Qwen byte tokenizer cannot require more than one token
        // per UTF-8 byte plus boundary tokens. Reject oversize single inputs
        // rather than silently truncating them to the 8192 token context.
        ensure!(
            memora_code::schedule::fits_embedding_context(
                texts.len(),
                texts.iter().map(|text| text.len()).sum(),
            ),
            "embedding input exceeds conservative 8192-token context bound"
        );
        self.uncertain = true;
        let result = memora_model::encode_measured(client, self.port, texts);
        // Quarantine only when the socket is dead. Parse errors, dimension
        // mismatches and read timeouts leave a live instance available.
        self.uncertain = result
            .as_ref()
            .is_err_and(memora_model::unreachable_endpoint);
        ensure!(self.lane.current(self.epoch), "embedding endpoint replaced");
        result
    }
}

impl Drop for Permit {
    fn drop(&mut self) {
        let mut state = self.lane.state.lock().unwrap();
        if self.epoch == state.epoch {
            state.busy = false;
            if self.uncertain {
                state.blocked = true;
                state.probe_failures = state.probe_failures.saturating_add(1);
                state.blocked_until =
                    Some(Instant::now() + unmanaged_backoff(state.probe_failures));
            } else {
                state.blocked = false;
                state.blocked_until = None;
                state.probe_failures = 0;
            }
            self.lane.changed.notify_all();
        }
    }
}

impl Scheduler {
    // Only rebind from a freshly verified model instance under the host lock.
    pub fn bind(&self, endpoint: Endpoint) -> u64 {
        let mut state = self.state.lock().unwrap();
        if state.endpoint != endpoint {
            *state = State {
                endpoint,
                epoch: state.epoch + 1,
                ..Default::default()
            };
            self.changed.notify_all();
        }
        state.epoch
    }
    pub fn current(&self, epoch: u64) -> bool {
        self.state.lock().unwrap().epoch == epoch
    }
    pub fn busy(&self) -> bool {
        self.state.lock().unwrap().busy
    }
    pub fn blocked(&self) -> bool {
        let state = self.state.lock().unwrap();
        state.blocked && !probe_ready(&state)
    }
    pub fn current_endpoint(&self) -> (Endpoint, u64) {
        let state = self.state.lock().unwrap();
        (state.endpoint, state.epoch)
    }
    #[cfg(test)]
    fn hold_quarantine(&self) {
        let mut state = self.state.lock().unwrap();
        if state.blocked {
            state.blocked_until = Some(Instant::now() + Duration::from_secs(3600));
        }
    }
    fn acquire(self: &Arc<Self>, state: &mut State) -> Permit {
        state.busy = true;
        Permit {
            lane: self.clone(),
            epoch: state.epoch,
            port: state.endpoint.port,
            uncertain: false,
        }
    }
    pub fn background(
        self: &Arc<Self>,
        epoch: u64,
        allowed: impl FnOnce() -> bool,
    ) -> Option<Permit> {
        let mut state = self.state.lock().unwrap();
        if state.epoch != epoch
            || (state.blocked && !probe_ready(&state))
            || state.busy
            || !state.waiting.is_empty()
            || !allowed()
        {
            return None;
        }
        Some(self.acquire(&mut state))
    }

    pub fn query(
        self: &Arc<Self>,
        epoch: u64,
        deadline: Instant,
        cancelled: &AtomicBool,
    ) -> Result<Permit> {
        let mut state = self.state.lock().unwrap();
        ensure!(epoch == state.epoch, "embedding endpoint replaced");
        ensure!(
            state.waiting.len() < MAX_WAITING,
            "embedding query queue full"
        );
        state.sequence += 1;
        let ticket = (deadline, state.sequence);
        state.waiting.insert(ticket);
        loop {
            let now = Instant::now();
            // Tickets were cleared on rebind. Never touch a new generation's queue.
            ensure!(epoch == state.epoch, "embedding endpoint replaced");
            if (state.blocked && !probe_ready(&state))
                || cancelled.load(Ordering::Acquire)
                || now >= deadline
            {
                state.waiting.remove(&ticket);
                self.changed.notify_all();
                ensure!(
                    !state.blocked || probe_ready(&state),
                    "embedding endpoint quarantined"
                );
                ensure!(
                    !cancelled.load(Ordering::Acquire),
                    "embedding query cancelled"
                );
                anyhow::bail!("embedding query deadline exceeded");
            }
            if !state.busy && state.waiting.first() == Some(&ticket) {
                state.waiting.remove(&ticket);
                return Ok(self.acquire(&mut state));
            }
            state = self
                .changed
                .wait_timeout(state, (deadline - now).min(Duration::from_millis(10)))
                .unwrap()
                .0;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::super::{Models, router::Router};
    use super::*;
    use std::{io::Write, net::TcpListener, sync::mpsc, thread, time::Duration};

    const TIMEOUT: Duration = Duration::from_secs(3);

    fn wait_for_queue(scheduler: &Scheduler, count: usize) {
        let until = Instant::now() + TIMEOUT;
        while scheduler.state.lock().unwrap().waiting.len() != count {
            assert!(Instant::now() < until, "query did not enqueue");
            thread::yield_now();
        }
    }

    #[test]
    fn only_one_in_flight_and_waiting_queries_precede_new_batches() {
        let scheduler = Arc::new(Scheduler::default());
        let old_batch = scheduler.background(0, || true).unwrap();
        let (tx, rx) = mpsc::channel();
        let deadline = Instant::now() + TIMEOUT;
        thread::scope(|scope| {
            for (i, offset) in [2, 0, 0].into_iter().enumerate() {
                let scheduler = &scheduler;
                let sender = tx.clone();
                scope.spawn(move || {
                    let slot = scheduler
                        .query(
                            0,
                            deadline + Duration::from_secs(offset),
                            &AtomicBool::new(false),
                        )
                        .unwrap();
                    sender.send((i, slot)).unwrap();
                });
                wait_for_queue(scheduler, i + 1);
            }
            drop(old_batch);
            for expected in [1, 2, 0] {
                assert!(scheduler.background(0, || true).is_none());
                let (id, permit) = rx.recv_timeout(TIMEOUT).unwrap();
                assert_eq!(id, expected);
                assert!(rx.try_recv().is_err());
                drop(permit);
            }
        });
        assert!(scheduler.background(0, || false).is_none());
        assert!(scheduler.background(0, || true).is_some());
    }

    #[test]
    fn queue_timeout_does_not_release_the_worker() {
        let scheduler = Arc::new(Scheduler::default());
        let worker = scheduler.background(0, || true).unwrap();
        assert!(
            scheduler
                .query(
                    0,
                    Instant::now() + Duration::from_millis(5),
                    &AtomicBool::new(false)
                )
                .is_err()
        );
        assert!(scheduler.state.lock().unwrap().waiting.is_empty());
        assert!(scheduler.busy());
        drop(worker);
        assert!(scheduler.background(0, || true).is_some());
    }

    #[test]
    fn query_arriving_during_batch_preparation_owns_the_next_dispatch() -> Result<()> {
        let current = Router::default();
        // Simulate an old worker still awaiting HTTP after a project switch.
        let listener = TcpListener::bind("127.0.0.1:0")?;
        let port = listener.local_addr()?.port();
        let epoch = current.primary.bind(Endpoint {
            port,
            ..Default::default()
        });
        let old = current.primary.background(epoch, || true).unwrap();
        let next = current.next_project();
        assert!(current.retire());
        listener.set_nonblocking(true)?;
        thread::scope(|scope| -> Result<()> {
            let query = scope.spawn(|| next.encode(&Mutex::new(Models::default()), port, "query"));
            wait_for_queue(&next.primary, 1);
            assert!(listener.accept().is_err());
            drop(old);
            // The prepared batch must lose, even before the query thread wakes up.
            assert!(next.primary.background(epoch, || true).is_none());
            let deadline = Instant::now() + TIMEOUT;
            let mut stream = loop {
                match listener.accept() {
                    Ok((stream, _)) => break stream,
                    Err(e)
                        if e.kind() == std::io::ErrorKind::WouldBlock
                            && Instant::now() < deadline =>
                    {
                        thread::yield_now()
                    }
                    Err(e) => return Err(e.into()),
                }
            };
            assert!(next.primary.busy());
            assert!(next.primary.background(epoch, || true).is_none());
            stream.write_all(
                b"HTTP/1.1 503 Unavailable\r\nContent-Length: 0\r\nConnection: close\r\n\r\n",
            )?;
            assert!(query.join().unwrap().is_err());
            assert!(next.primary.background(epoch, || true).is_some());
            Ok(())
        })
    }
}

#[cfg(test)]
mod lifecycle {
    use super::*;
    use std::{
        io::{Read, Write},
        thread,
    };

    #[test]
    fn invalidated_instance_cannot_release_or_quarantine_its_replacement() {
        let scheduler = Arc::new(Scheduler::default());
        let mut old = scheduler.background(0, || true).unwrap();
        old.uncertain = true;
        let epoch = scheduler.bind(Endpoint {
            launch: 2,
            ..Default::default()
        });
        let live = scheduler.background(epoch, || true).unwrap();
        drop(old);
        assert!(scheduler.busy());
        assert!(!scheduler.blocked());
        drop(live);
        assert!(scheduler.background(0, || true).is_none());
        assert!(scheduler.background(epoch, || true).is_some());
    }

    fn serve_embedding(reply: impl Fn() -> String + Send + 'static) -> u16 {
        let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let port = listener.local_addr().unwrap().port();
        thread::spawn(move || {
            for stream in listener.incoming().take(4) {
                let mut stream = stream.unwrap();
                let mut buf = [0; 1024];
                let _ = stream.read(&mut buf);
                let body = reply();
                let _ = stream.write_all(
                    format!(
                        "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
                        body.len()
                    )
                    .as_bytes(),
                );
            }
        });
        port
    }

    fn infer_once(port: u16, timeout: Duration) -> (Arc<Scheduler>, u64, anyhow::Result<()>) {
        let scheduler = Arc::new(Scheduler::default());
        let epoch = scheduler.bind(Endpoint {
            launch: 1,
            port,
            pid: 99,
        });
        let slot = scheduler.background(epoch, || true).unwrap();
        let client = memora_model::client_with_timeout(timeout);
        let result = slot.infer(&client, &["abc"]).map(|_| ());
        (scheduler, epoch, result)
    }

    #[test]
    fn parse_or_dimension_error_does_not_quarantine_the_endpoint() {
        let port = serve_embedding(|| {
            serde_json::json!({
                "model": memora_model::MODEL,
                "data": [{"index": 0, "embedding": [1.0, 0.0]}]
            })
            .to_string()
        });
        let (scheduler, epoch, result) = infer_once(port, Duration::from_secs(1));
        assert!(result.is_err());
        assert!(!scheduler.blocked());
        assert!(scheduler.background(epoch, || true).is_some());

        let port = serve_embedding(|| "not-json".into());
        let (scheduler, epoch, result) = infer_once(port, Duration::from_secs(1));
        assert!(result.is_err());
        assert!(!scheduler.blocked());
        assert!(scheduler.background(epoch, || true).is_some());
    }

    #[test]
    fn read_timeout_does_not_permanently_isolate_a_live_endpoint() {
        let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let endpoint = Endpoint {
            launch: 1,
            port: listener.local_addr().unwrap().port(),
            pid: 99,
        };
        let scheduler = Arc::new(Scheduler::default());
        let epoch = scheduler.bind(endpoint);
        // Keep the socket open with no reply to force a read timeout.
        let slot = scheduler.background(epoch, || true).unwrap();
        let client = memora_model::client_with_timeout(Duration::from_millis(35));
        assert!(slot.infer(&client, &["abc"]).is_err());
        assert!(!scheduler.blocked());
        assert_eq!(scheduler.bind(endpoint), epoch);
        assert!(scheduler.background(epoch, || true).is_some());
        drop(listener);
    }

    #[test]
    fn connection_error_blocks_new_admissions_until_a_new_instance() {
        let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let endpoint = Endpoint {
            launch: 1,
            port: listener.local_addr().unwrap().port(),
            pid: 99,
        };
        drop(listener);
        let scheduler = Arc::new(Scheduler::default());
        let epoch = scheduler.bind(endpoint);
        let slot = scheduler.background(epoch, || true).unwrap();
        let client = memora_model::client_with_timeout(Duration::from_secs(1));
        assert!(slot.infer(&client, &["abc"]).is_err());
        scheduler.hold_quarantine();
        assert!(scheduler.blocked());
        assert_eq!(scheduler.bind(endpoint), epoch);
        assert!(scheduler.background(epoch, || true).is_none());
        assert!(
            scheduler
                .query(
                    epoch,
                    Instant::now() + Duration::from_millis(5),
                    &AtomicBool::new(false)
                )
                .is_err()
        );
        let next = scheduler.bind(Endpoint {
            launch: 2,
            ..endpoint
        });
        assert!(scheduler.background(next, || true).is_some());
    }

    #[test]
    fn unmanaged_endpoint_probes_after_quarantine_backoff() {
        let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let port = listener.local_addr().unwrap().port();
        drop(listener);
        let endpoint = Endpoint {
            launch: 0,
            pid: 0,
            port,
        };
        let scheduler = Arc::new(Scheduler::default());
        let epoch = scheduler.bind(endpoint);
        let slot = scheduler.background(epoch, || true).unwrap();
        let client = memora_model::client_with_timeout(Duration::from_secs(1));
        assert!(slot.infer(&client, &["abc"]).is_err());
        assert!(scheduler.blocked());
        assert_eq!(scheduler.bind(endpoint), epoch);
        assert!(scheduler.background(epoch, || true).is_none());

        let recovered = std::net::TcpListener::bind(("127.0.0.1", port)).unwrap();
        thread::spawn(move || {
            let (mut stream, _) = recovered.accept().unwrap();
            let mut buf = [0; 1024];
            let _ = stream.read(&mut buf);
            let body = serde_json::json!({
                "model": memora_model::MODEL,
                "data": [{"index": 0, "embedding": vec![1.0; memora_model::DIM]}]
            })
            .to_string();
            let _ = stream.write_all(
                format!(
                    "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
                    body.len()
                )
                .as_bytes(),
            );
        });
        thread::sleep(unmanaged_backoff(1) + Duration::from_millis(20));
        let slot = scheduler.background(epoch, || true).unwrap();
        slot.infer(&client, &["abc"]).unwrap();
        assert!(!scheduler.blocked());
        assert!(scheduler.background(epoch, || true).is_some());
    }
}
