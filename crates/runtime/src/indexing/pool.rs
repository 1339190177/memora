//! Only the controller touches SQLite. Workers have at most one outstanding
//! batch each. Batch size follows a latency budget, and a pause drops the
//! next batch before it is dispatched.
use super::{Models, Request};
use anyhow::Result;
use memora_code::schedule::{self, KindTokens, RateModel, Throughput};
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
    model: RateModel,
}

impl Lane {
    fn start(helper: bool, accelerated: bool, tx: mpsc::Sender<Completed>) -> Result<Self> {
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
            model: RateModel::prior(!helper && accelerated),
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
    cpu_enabled: bool,
    helper: Option<(u32, u16)>,
    check_helper: Instant,
    item_ceiling: usize,
    batch_budget: Duration,
    paused: bool,
    kinds: KindTokens,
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
        batch_budget: Duration,
    ) -> Result<Self> {
        let (tx, rx) = mpsc::channel();
        Ok(Self {
            host: host.clone(),
            router,
            primary: Lane::start(false, parallel, tx.clone())?,
            cpu: Lane::start(true, false, tx)?,
            rx,
            cpu_enabled,
            helper: None,
            check_helper: Instant::now(),
            item_ceiling: if parallel { 32 } else { 8 },
            batch_budget,
            paused: false,
            kinds: KindTokens::default(),
            retry: None,
        })
    }

    pub fn set_paused(&mut self, paused: bool) {
        self.paused = paused;
    }

    pub fn throughput(&self) -> Throughput {
        // A stopped helper keeps its old samples on the lane. Leave them out
        // until a live helper process exists again.
        // `cpu_enabled` drops on a helper error even if `retire` cannot clear
        // `helper` while a query still holds the CPU route.
        let helper = (self.cpu_enabled && self.helper.is_some()).then_some(&self.cpu.model);
        Throughput::from_lanes(
            &self.primary.model,
            helper,
            &self.kinds,
            self.paused,
            self.batch_budget,
        )
    }

    pub fn active(&self) -> Option<Priority> {
        self.primary.active.or(self.cpu.active)
    }

    pub fn retrying(&self) -> bool {
        self.retry.is_some_and(|at| Instant::now() < at)
    }

    fn stop_helper(&mut self) {
        if self.router.retire() && self.helper.take().is_some() {
            self.cpu.model = RateModel::prior(false);
            if let Some(host) = self.host.upgrade() {
                host.lock().unwrap().stop_helper();
            }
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

    pub fn dispatch(&mut self, pid: u32, port: u16, queue: &mut AutoQueue<'_>) -> Result<()> {
        // A pause is applied before take(), so the batch is never encoded
        // only to be discarded. Each lane already holds at most one batch.
        if !schedule::admit_batch(self.paused) {
            return Ok(());
        }
        if self.primary.active.is_none() {
            let budget = self
                .primary
                .model
                .batch(self.batch_budget, self.item_ceiling);
            if let Some(batch) = queue.take_limited(false, budget)? {
                self.primary.send(port, batch)?;
                self.router.primary(true);
            }
        }
        if self.cpu.active.is_none()
            && queue.backlog() > 320
            && let Some(port) = self.helper_port(pid)
            && let Some((child, _)) = self.helper
            && self.router.claim_bulk(pid, child, port)
        {
            let budget = self.cpu.model.batch(self.batch_budget, 32);
            if let Some(batch) = queue.take_limited(true, budget)? {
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
                let items = done.batch.texts().len();
                let tokens = done.batch.tokens();
                let kind = done.batch.kind();
                if done.helper {
                    self.cpu.model.observe(items, tokens, done.elapsed);
                } else {
                    self.retry = None;
                    self.primary.model.observe(items, tokens, done.elapsed);
                }
                self.kinds.observe(kind, items, tokens);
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
                    self.primary.model.infer_tokens_per_sec =
                        (self.primary.model.infer_tokens_per_sec / 2.0).max(1.0);
                }
            }
        }
        Ok(())
    }
}
