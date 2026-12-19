//! Only the controller touches SQLite. Workers have at most one outstanding
//! batch each. A slow CPU completion never imposes a barrier on Metal.
use super::{Models, Request};
use anyhow::Result;
use memora_context::code::{AutoQueue, Batch, IndexTimer, Priority};
use memora_memory::{embedding, models};
use std::{
    sync::{Mutex, Weak, mpsc},
    thread,
    time::{Duration, Instant},
};

type Host = Weak<Mutex<Models>>;

struct Completed {
    batch: Batch,
    helper: bool,
    elapsed: Duration,
    result: Result<Vec<embedding::Unit>>,
}

struct Lane {
    tx: mpsc::SyncSender<(u16, Batch)>,
    active: Option<Priority>,
    sent: Option<Instant>,
}

impl Lane {
    fn start(helper: bool, tx: mpsc::Sender<Completed>) -> Result<Self> {
        let (sender, rx) = mpsc::sync_channel::<(u16, Batch)>(1);
        thread::Builder::new()
            .name(
                if helper {
                    "memora-code-cpu"
                } else {
                    "memora-code-primary"
                }
                .into(),
            )
            .spawn(move || {
                let client = embedding::client(15);
                for (port, batch) in rx {
                    let mut timer = IndexTimer::start();
                    let start = Instant::now();
                    let texts = batch.texts();
                    let result = embedding::encode(&client, port, &texts);
                    let elapsed = start.elapsed();
                    let device = if helper { "cpu" } else { "primary" };
                    timer.record(
                        if helper { "batch.cpu" } else { "batch.primary" },
                        batch.kind(),
                        texts.len(),
                        batch.bytes(),
                    );
                    timer.record("batch.tokens", device, batch.tokens(), batch.copies());
                    timer.record(
                        "batch.infer",
                        device,
                        texts.len(),
                        elapsed.as_millis() as usize,
                    );
                    if tx
                        .send(Completed {
                            batch,
                            helper,
                            elapsed,
                            result,
                        })
                        .is_err()
                    {
                        break;
                    }
                }
            })?;
        Ok(Self {
            tx: sender,
            active: None,
            sent: None,
        })
    }

    fn send(&mut self, port: u16, batch: Batch) -> Result<()> {
        self.active = Some(batch.priority());
        self.sent = Some(Instant::now());
        self.tx
            .send((port, batch))
            .map_err(|_| anyhow::anyhow!("code worker stopped"))
    }
}

pub(crate) struct Pool {
    host: Host,
    router: std::sync::Arc<super::router::Router>,
    primary: Lane,
    cpu: Lane,
    rx: mpsc::Receiver<Completed>,
    parallel: bool,
    cpu_enabled: bool,
    helper: Option<(u32, u16)>,
    check_helper: Instant,
    limit: usize,
    bytes: usize,
    retry: Option<Instant>,
}

impl Drop for Pool {
    fn drop(&mut self) {
        self.router.reset();
        self.stop_helper();
    }
}

impl Pool {
    pub fn new(
        host: &Host,
        parallel: bool,
        cpu_enabled: bool,
        router: std::sync::Arc<super::router::Router>,
    ) -> Result<Self> {
        let (tx, rx) = mpsc::channel();
        Ok(Self {
            host: host.clone(),
            router,
            primary: Lane::start(false, tx.clone())?,
            cpu: Lane::start(true, tx)?,
            rx,
            parallel,
            cpu_enabled,
            helper: None,
            check_helper: Instant::now(),
            limit: if parallel { 32 } else { 4 },
            bytes: 3000,
            retry: None,
        })
    }

    pub fn active(&self) -> Option<Priority> {
        self.primary.active.or(self.cpu.active)
    }

    pub fn retrying(&self) -> bool {
        self.retry.is_some_and(|at| Instant::now() < at)
    }

    fn stop_helper(&mut self) {
        if self.router.retire()
            && self.helper.take().is_some()
            && let Some(host) = self.host.upgrade()
        {
            host.lock().unwrap().stop_helper();
        }
    }

    fn helper_port(&mut self, pid: u32) -> Option<u16> {
        if !self.cpu_enabled || Instant::now() < self.check_helper {
            return None;
        }
        let host = self.host.upgrade()?;
        let endpoint = host.lock().unwrap().helper(pid);
        let Ok((id, port)) = endpoint else {
            self.cpu_enabled = false;
            self.stop_helper();
            return None;
        };
        if self.helper == Some((id, port)) {
            return Some(port);
        }
        self.helper = Some((id, port));
        if models::catalog(port, None, embedding::MODEL).is_ok() {
            return Some(port);
        }
        // A starting helper must not delay the next primary dispatch.
        self.helper = Some((0, port));
        self.check_helper = Instant::now() + Duration::from_millis(200);
        None
    }

    pub fn dispatch(&mut self, pid: u32, queue: &mut AutoQueue<'_>) -> Result<()> {
        if self.primary.active.is_none()
            && let Some(batch) = queue.take(false, self.limit, self.bytes)?
        {
            self.primary.send(Models::embedding_port(), batch)?;
            self.router.primary(true);
        }
        if self.cpu.active.is_none()
            && queue.backlog() > 320
            && let Some(port) = self.helper_port(pid)
            && let Some((child, _)) = self.helper
            && self.router.claim_bulk(pid, child, port)
        {
            if let Some(batch) = queue.take(true, 32, 3000)? {
                self.cpu.send(port, batch)?;
            } else {
                self.router.complete();
            }
        }
        Ok(())
    }

    pub fn idle(&mut self) {
        if self.cpu.active.is_none() {
            self.stop_helper();
        }
    }

    pub fn collect(&mut self, queue: &mut AutoQueue<'_>, job: &Request) -> Result<()> {
        let done = match self.rx.recv_timeout(Duration::from_millis(50)) {
            Ok(done) => done,
            Err(mpsc::RecvTimeoutError::Timeout) => return Ok(()),
            Err(e) => return Err(e.into()),
        };
        let lane = if done.helper {
            self.router.complete();
            &mut self.cpu
        } else {
            self.router.primary(false);
            &mut self.primary
        };
        lane.active = None;
        if let Some(sent) = lane.sent.take() {
            let mut timer = IndexTimer::start();
            timer.record(
                "batch.wait",
                if done.helper { "cpu" } else { "primary" },
                done.batch.texts().len(),
                sent.elapsed().as_millis() as usize,
            );
        }
        if !job.active() {
            return Ok(());
        }
        match done.result {
            Ok(vectors) => {
                let n = vectors.len();
                if !done.helper {
                    self.retry = None;
                    if self.parallel {
                        // Bound long requests without penalizing the next run
                        // of short summaries on a fast accelerator.
                        self.bytes = match done.elapsed.as_millis() {
                            0..=80 => (self.bytes + 256).min(3000),
                            150.. => (self.bytes * 3 / 4).max(768),
                            _ => self.bytes,
                        };
                    } else {
                        self.limit = super::next_batch(self.limit, done.elapsed);
                    }
                }
                queue.commit(done.batch, vectors)?;
                job.update(|s| {
                    if done.helper {
                        s.cpu_vectors += n;
                    } else {
                        s.primary_vectors += n;
                    }
                });
            }
            Err(e) => {
                let mut timer = IndexTimer::start();
                timer.record(
                    "batch.retry",
                    if done.helper { "cpu" } else { "primary" },
                    done.batch.texts().len(),
                    0,
                );
                queue.retry(done.batch);
                eprintln!("Memora code vectors: {e}");
                if done.helper {
                    self.cpu_enabled = false;
                    self.stop_helper();
                } else {
                    self.retry = Some(Instant::now() + Duration::from_secs(10));
                    self.limit = (self.limit / 2).max(1);
                }
            }
        }
        Ok(())
    }
}
