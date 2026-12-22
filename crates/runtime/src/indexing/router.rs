//! Route queries only to live, compatible instances. The worker keeps its
//! permit after the caller's deadline until the actual HTTP operation ends.
use super::{
    IndexTimer, Models, embedding, foreground,
    scheduler::{Endpoint, Permit, Scheduler},
};
use anyhow::{Result, ensure};
use std::{
    sync::{
        Arc, Mutex,
        atomic::{AtomicBool, AtomicU64, Ordering},
        mpsc,
    },
    time::{Duration, Instant},
};

#[derive(Default)]
pub(crate) struct Router {
    state: Mutex<State>,
    pub(super) primary: Arc<Scheduler>,
    pub(super) cpu: Arc<Scheduler>,
    cancelled: Arc<AtomicBool>,
    embed_life: Mutex<Option<(Arc<AtomicU64>, u64)>>,
}

#[derive(Default)]
struct State {
    helper: Option<(u32, Endpoint, u64)>,
    last_query: Option<Instant>,
    metrics: RouterMetrics,
}

#[derive(Clone, Copy, Debug, Default)]
pub(crate) struct RouterMetrics {
    pub queries: u64,
    pub query_wait_ms: u64,
    pub reserve_denials: u64,
    pub cpu_reserved: bool,
}

impl Router {
    pub fn next_project(&self) -> Self {
        self.cancel();
        Self {
            primary: self.primary.clone(),
            cpu: self.cpu.clone(),
            embed_life: Mutex::new(self.embed_life.lock().unwrap().clone()),
            ..Default::default()
        }
    }

    pub fn cancelled(&self) -> bool {
        self.cancelled.load(Ordering::Acquire)
    }

    pub fn cancel(&self) {
        self.cancelled.store(true, Ordering::Release);
    }

    pub fn interactive(&self) -> bool {
        self.recent(Duration::from_secs(2))
    }
    pub fn reserve_helper(&self) -> bool {
        let mut state = self.state.lock().unwrap();
        let reserved = state
            .last_query
            .is_some_and(|t| t.elapsed() < Duration::from_millis(650));
        if reserved {
            state.metrics.reserve_denials += 1;
        }
        reserved
    }

    pub fn metrics(&self) -> RouterMetrics {
        let state = self.state.lock().unwrap();
        RouterMetrics {
            cpu_reserved: state.helper.is_some()
                && state
                    .last_query
                    .is_some_and(|t| t.elapsed() < Duration::from_millis(650)),
            ..state.metrics
        }
    }

    fn recent(&self, window: Duration) -> bool {
        self.state
            .lock()
            .unwrap()
            .last_query
            .is_some_and(|t| t.elapsed() < window)
    }

    pub fn set_helper(&self, primary: u32, endpoint: Endpoint) -> u64 {
        let epoch = self.cpu.bind(endpoint);
        self.state.lock().unwrap().helper = Some((primary, endpoint, epoch));
        epoch
    }

    pub fn retire(&self) -> bool {
        self.state.lock().unwrap().helper = None;
        !self.cpu.busy()
    }

    pub fn bind(&self, host: &mut Models, port: u16) -> Result<(Endpoint, u64)> {
        let (launch, pid) = host.embedding_identity(port)?;
        let endpoint = Endpoint { launch, pid, port };
        let epoch = self.primary.bind(endpoint);
        *self.embed_life.lock().unwrap() = Some((host.embed_life(), host.embed_generation()));
        Ok((endpoint, epoch))
    }
    fn same_embed_life(&self) -> bool {
        self.embed_life
            .lock()
            .unwrap()
            .as_ref()
            .is_none_or(|(life, generation)| life.load(Ordering::Acquire) == *generation)
    }

    fn model_guard(
        models: &Mutex<Models>,
        deadline: Instant,
    ) -> Result<std::sync::MutexGuard<'_, Models>> {
        // A simultaneous background identity check is a short critical section.
        // Fingerprinting or model startup can hold the lock longer than a few
        // dozen milliseconds; wait a bounded interval before giving up.
        let until = deadline.min(Instant::now() + Duration::from_millis(250));
        loop {
            match models.try_lock() {
                Ok(guard) => return Ok(guard),
                Err(std::sync::TryLockError::WouldBlock) if Instant::now() < until => {
                    std::thread::sleep(Duration::from_millis(1))
                }
                _ => anyhow::bail!("model host busy"),
            }
        }
    }

    fn request(&self, permit: Permit, text: &str, deadline: Instant) -> Result<embedding::Unit> {
        let (send, recv) = mpsc::sync_channel(1);
        let cancelled = self.cancelled.clone();
        let input = text.to_owned();
        std::thread::Builder::new()
            .name("memora-query-http".into())
            .spawn(move || {
                if cancelled.load(Ordering::Acquire) || Instant::now() >= deadline {
                    return;
                }
                let mut timer = IndexTimer::start();
                let result =
                    permit
                        .infer(&embedding::client(15), &[&input])
                        .map(|(mut values, tokens)| {
                            timer.record(
                                "query.tokens",
                                if tokens.is_some() {
                                    "measured"
                                } else {
                                    "estimated"
                                },
                                tokens.unwrap_or_else(|| input.split_whitespace().count()),
                                input.len(),
                            );
                            values.remove(0)
                        });
                let _ = send.send(result);
            })?;
        loop {
            ensure!(
                !self.cancelled.load(Ordering::Acquire),
                "embedding query cancelled"
            );
            let left = deadline.saturating_duration_since(Instant::now());
            ensure!(!left.is_zero(), "embedding query deadline exceeded");
            match recv.recv_timeout(left.min(Duration::from_millis(10))) {
                Ok(result) => {
                    ensure!(
                        Instant::now() < deadline && !self.cancelled.load(Ordering::Acquire),
                        "embedding query expired"
                    );
                    return result;
                }
                Err(mpsc::RecvTimeoutError::Timeout) => continue,
                Err(_) => anyhow::bail!("embedding query stopped"),
            }
        }
    }

    pub fn encode(
        &self,
        models: &Mutex<Models>,
        primary: u16,
        text: &str,
    ) -> Result<embedding::Unit> {
        let _guard = foreground();
        let started = Instant::now();
        let result = self.route(models, primary, text);
        let mut state = self.state.lock().unwrap();
        state.metrics.queries += 1;
        state.metrics.query_wait_ms += started.elapsed().as_millis() as u64;
        result
    }

    fn encode_external(&self, port: u16, text: &str, deadline: Instant) -> Result<embedding::Unit> {
        ensure!(
            !self.cancelled.load(Ordering::Acquire),
            "embedding query cancelled"
        );
        let left = deadline.saturating_duration_since(Instant::now());
        ensure!(!left.is_zero(), "embedding query deadline exceeded");
        let timeout = left.min(Duration::from_secs(15));
        let mut values =
            embedding::encode(&embedding::client_with_timeout(timeout), port, &[text])?;
        Ok(values.remove(0))
    }

    fn route(&self, models: &Mutex<Models>, primary: u16, text: &str) -> Result<embedding::Unit> {
        let start = Instant::now();
        let deadline = start + Duration::from_secs(5);
        let mut timer = IndexTimer::start();
        let mut lane = "primary";
        let (endpoint, epoch, helper) = match Self::model_guard(models, deadline) {
            Ok(mut host) => {
                // Keep the managed scheduler on its listen port. A settings
                // change to another server must still encode that endpoint.
                if host
                    .managed_embed_port()
                    .is_some_and(|managed| managed != primary)
                {
                    drop(host);
                    timer.record("query.route", "external", 1, 0);
                    let value = self.encode_external(primary, text, deadline)?;
                    timer.record("query.encode", "external", 1, text.len());
                    return Ok(value);
                }
                let (endpoint, epoch) = self.bind(&mut host, primary)?;
                #[cfg(test)]
                println!("HOST {}", start.elapsed().as_secs_f64() * 1000.);
                let mut state = self.state.lock().unwrap();
                state.last_query = Some(start);
                let helper = state
                    .helper
                    .filter(|&(pid, cpu, _)| {
                        pid == endpoint.pid
                            && cpu.launch == endpoint.launch
                            && (self.primary.busy() || self.primary.blocked())
                            && host.helper_matches(pid, cpu.pid, cpu.port)
                    })
                    .and_then(|(_, cpu, version)| {
                        self.cpu
                            .background(version, || !self.cancelled())
                            .map(|permit| (cpu, version, permit))
                    });
                (endpoint, epoch, helper)
            }
            Err(error) => {
                // Helper inspection needs the host lock. A contended lock must
                // not fail a query that already has a live primary binding.
                let (endpoint, epoch) = self.primary.current_endpoint();
                if endpoint.port != 0 && endpoint.port != primary {
                    timer.record("query.route", "external", 1, 0);
                    let value = self.encode_external(primary, text, deadline)?;
                    timer.record("query.encode", "external", 1, text.len());
                    return Ok(value);
                }
                ensure!(endpoint.port == primary, "{error}");
                #[cfg(test)]
                println!("HOST {}", start.elapsed().as_secs_f64() * 1000.);
                let mut state = self.state.lock().unwrap();
                state.last_query = Some(start);
                (endpoint, epoch, None)
            }
        };
        if let Some((cpu, version, permit)) = helper {
            timer.record("query.route", "cpu", 1, 0);
            let result = self.request(permit, text, start + Duration::from_millis(180));
            if let Ok(value) = result
                && self.cpu.current(version)
                && models
                    .try_lock()
                    .is_ok_and(|mut host| host.helper_matches(endpoint.pid, cpu.pid, cpu.port))
            {
                #[cfg(test)]
                println!("QUEUE cpu 0");
                timer.record("query.encode", "cpu", 1, text.len());
                return Ok(value);
            }
            timer.record("query.failed", "cpu", 1, 0);
            lane = "fallback";
        }
        timer.record("query.route", lane, 1, 0);
        #[cfg(test)]
        let tq = Instant::now();
        let permit = self.primary.query(epoch, deadline, &self.cancelled)?;
        #[cfg(test)]
        println!("QUEUE {} {}", lane, tq.elapsed().as_secs_f64() * 1000.);
        timer.record("query.queue", lane, 1, 0);
        let valid = || match models.try_lock() {
            Ok(mut host) => {
                host.embedding_identity(primary).ok() == Some((endpoint.launch, endpoint.pid))
            }
            // Do not restart the 250 ms lock wait while holding a permit.
            // A busy host lock is not evidence that the bound instance changed.
            Err(std::sync::TryLockError::WouldBlock) => {
                self.primary.current(epoch) && endpoint.port == primary && self.same_embed_life()
            }
            Err(_) => false,
        };
        ensure!(valid(), "embedding instance changed");
        let value = self.request(permit, text, deadline)?;
        ensure!(
            self.primary.current(epoch) && valid(),
            "embedding instance changed"
        );
        timer.record("query.encode", lane, 1, text.len());
        Ok(value)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::models::Models;
    use std::{
        io::{Read, Write},
        net::TcpListener,
        thread,
    };

    #[test]
    fn caller_leaves_before_http_finishes_and_late_reply_is_discarded() -> Result<()> {
        for cancel in [false, true] {
            let listener = TcpListener::bind("127.0.0.1:0")?;
            let router = Router::default();
            let endpoint = Endpoint {
                port: listener.local_addr()?.port(),
                ..Default::default()
            };
            let version = router.primary.bind(endpoint);
            let permit = router.primary.background(version, || true).unwrap();
            thread::scope(|scope| -> Result<()> {
                let request = scope.spawn(|| {
                    router.request(
                        permit,
                        "abc",
                        Instant::now()
                            + if cancel {
                                Duration::from_secs(3)
                            } else {
                                Duration::from_millis(150)
                            },
                    )
                });
                listener.set_nonblocking(true)?;
                let limit = Instant::now() + Duration::from_secs(2);
                let mut stream = loop {
                    match listener.accept() {
                        Ok((s, _)) => break s,
                        Err(e)
                            if e.kind() == std::io::ErrorKind::WouldBlock
                                && Instant::now() < limit =>
                        {
                            thread::sleep(Duration::from_millis(1))
                        }
                        Err(e) => return Err(e.into()),
                    }
                };
                stream.set_nonblocking(false)?;
                stream.set_read_timeout(Some(Duration::from_secs(1)))?;
                let mut buf = [0; 1024];
                assert!(stream.read(&mut buf)? > 0);
                if cancel {
                    let _next = router.next_project();
                }
                assert!(request.join().unwrap().is_err());
                assert!(router.primary.busy());
                assert!(router.primary.background(version, || true).is_none());
                let body=serde_json::json!({"model":embedding::MODEL,"data":[{"index":0,"embedding":vec![1.;embedding::DIM]}]}).to_string();
                write!(
                    stream,
                    "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{}",
                    body.len(),
                    body
                )?;
                while router.primary.busy() && Instant::now() < limit {
                    thread::sleep(Duration::from_millis(1));
                }
                assert!(router.primary.background(version, || true).is_some());
                Ok(())
            })?;
        }
        Ok(())
    }

    #[test]
    fn reservations_and_metrics_are_scoped_to_the_active_project() {
        let router = Router::default();
        router.set_helper(
            1,
            Endpoint {
                port: 2,
                pid: 2,
                launch: 1,
            },
        );
        router.state.lock().unwrap().last_query = Some(Instant::now());
        assert!(router.reserve_helper());
        assert!(router.metrics().cpu_reserved);
        assert_eq!(router.metrics().reserve_denials, 1);
        let next = router.next_project();
        assert!(!next.reserve_helper());
        assert_eq!(next.metrics().reserve_denials, 0);
    }

    #[test]
    fn helper_has_its_own_slot_and_is_not_retired_while_busy() {
        let router = Router::default();
        let version = router.set_helper(
            1,
            Endpoint {
                port: 2,
                pid: 2,
                launch: 1,
            },
        );
        let slot = router.cpu.background(version, || true).unwrap();
        assert!(!router.retire());
        assert!(router.primary.background(0, || true).is_some());
        assert!(router.next_project().cpu.busy());
        drop(slot);
        assert!(router.retire());
    }

    fn serve_vector(listener: TcpListener) {
        thread::spawn(move || {
            for stream in listener.incoming().take(4) {
                let mut stream = stream.unwrap();
                // A TCP read may stop at the headers. Closing with an unread
                // request body resets the connection on macOS.
                use std::io::{BufRead, BufReader};
                stream
                    .set_read_timeout(Some(Duration::from_secs(2)))
                    .unwrap();
                let mut request = BufReader::new(&stream);
                let mut length = 0;
                loop {
                    let mut line = String::new();
                    if request.read_line(&mut line).unwrap() == 0 || line == "\r\n" {
                        break;
                    }
                    if let Some((key, value)) = line.split_once(':')
                        && key.eq_ignore_ascii_case("content-length")
                    {
                        length = value.trim().parse::<usize>().unwrap();
                    }
                }
                request.read_exact(&mut vec![0; length]).unwrap();
                let body = serde_json::json!({
                    "model": embedding::MODEL,
                    "data": [{"index": 0, "embedding": vec![1.; embedding::DIM]}]
                })
                .to_string();
                let _ = write!(
                    stream,
                    "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{}",
                    body.len(),
                    body
                );
            }
        });
    }

    #[test]
    fn contended_model_lock_falls_back_to_the_bound_primary() -> Result<()> {
        let listener = TcpListener::bind("127.0.0.1:0")?;
        let port = listener.local_addr()?.port();
        serve_vector(listener);
        let router = Router::default();
        router.primary.bind(Endpoint {
            port,
            ..Default::default()
        });
        let models = Mutex::new(Models::default());
        let held = models.lock().unwrap();
        thread::scope(|scope| {
            let query = scope.spawn(|| router.encode(&models, port, "query"));
            // Hold past the 250 ms lock wait so routing must use the bound primary.
            thread::sleep(Duration::from_millis(400));
            drop(held);
            query.join().unwrap()
        })?;
        Ok(())
    }

    #[test]
    fn contended_model_lock_fails_when_no_primary_is_bound() {
        let router = Router::default();
        let models = Mutex::new(Models::default());
        let held = models.lock().unwrap();
        let started = Instant::now();
        let error = match router.encode(&models, 9, "query") {
            Ok(_) => panic!("expected model host busy"),
            Err(error) => error.to_string(),
        };
        drop(held);
        assert!(started.elapsed() < Duration::from_secs(2));
        assert!(error.contains("model host busy"), "{error}");
    }

    #[test]
    fn configured_external_port_encodes_without_rebinding_the_managed_scheduler() -> Result<()> {
        let managed = TcpListener::bind("127.0.0.1:0")?;
        let managed_port = managed.local_addr()?.port();
        let external = TcpListener::bind("127.0.0.1:0")?;
        let external_port = external.local_addr()?.port();
        serve_vector(external);
        let router = Router::default();
        let managed_epoch = router.primary.bind(Endpoint {
            launch: 7,
            pid: 7,
            port: managed_port,
        });
        let mut models = Models::default();
        models.set_managed_embed_port_for_test(Some(managed_port));
        router.encode(&Mutex::new(models), external_port, "query")?;
        assert_eq!(router.primary.current_endpoint().1, managed_epoch);
        assert_eq!(router.primary.current_endpoint().0.port, managed_port);
        drop(managed);
        Ok(())
    }

    #[test]
    fn busy_lock_rejects_a_replaced_embedding_generation() -> Result<()> {
        let listener = TcpListener::bind("127.0.0.1:0")?;
        let port = listener.local_addr()?.port();
        serve_vector(listener);
        let router = Router::default();
        let models = Mutex::new(Models::default());
        router.bind(&mut models.lock().unwrap(), port)?;
        let held = models.lock().unwrap();
        held.bump_embed_life_for_test();
        let error = match router.encode(&models, port, "query") {
            Ok(_) => panic!("expected embedding instance changed"),
            Err(error) => error.to_string(),
        };
        drop(held);
        assert!(error.contains("embedding instance changed"), "{error}");
        Ok(())
    }
}
