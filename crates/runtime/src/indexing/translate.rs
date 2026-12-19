//! Local CPU translation of the query only. The workbench requires explicit paths.
use memora_context::code::CodeResults;
use std::{
    io::{BufRead, BufReader, Write},
    path::PathBuf,
    process::{Child, Command, Stdio},
    sync::mpsc::{self, Receiver, SyncSender},
    time::{Duration, Instant},
};

const BUDGET: Duration = Duration::from_millis(300);
struct Task {
    text: String,
    until: Instant,
    reply: mpsc::Sender<String>,
}
pub(crate) struct Ticket {
    until: Instant,
    message: Receiver<String>,
}
pub(crate) struct Translator {
    child: Child,
    tx: SyncSender<Task>,
    next: u64,
    pending: Option<(i64, u64, Ticket, CodeResults, usize)>,
}

impl Drop for Translator {
    fn drop(&mut self) {
        let _ = self.child.kill();
        let _ = self.child.wait();
    }
}

impl Translator {
    pub fn configured() -> Option<Self> {
        let exe = PathBuf::from(std::env::var_os("MEMORA_MT_PYTHON")?);
        let model = PathBuf::from(std::env::var_os("MEMORA_MT_ZH_EN")?);
        Self::open(exe, model)
    }

    #[cfg(feature = "cli-translation")]
    pub(crate) fn cli(text: &str) -> Option<(Self, Ticket)> {
        if !text.chars().any(|c| ('\u{3400}'..='\u{9fff}').contains(&c))
            || text.len() > 1024
            || memora_memory::sensitive(text)
        {
            return None;
        }
        let mut worker = if std::env::var_os("MEMORA_MT_PYTHON").is_some()
            || std::env::var_os("MEMORA_MT_ZH_EN").is_some()
        {
            Self::configured()?
        } else {
            let cache = PathBuf::from(std::env::var_os("HOME")?).join(".cache/memora");
            Self::open(cache.join("mt-venv/bin/python"), cache.join("mt"))?
        };
        // A one-shot process pays interpreter and model startup.
        let ticket = worker.submit(text, Duration::from_millis(1200))?;
        Some((worker, ticket))
    }

    fn open(exe: PathBuf, model: PathBuf) -> Option<Self> {
        if !exe.is_absolute()
            || !exe.is_file()
            || !model.is_absolute()
            || !model.join("model.bin").is_file()
        {
            return None;
        }
        let mut child = Command::new(exe)
            .env_clear()
            .args(["-I", "-u", "-c", include_str!("translate.py")])
            .arg(model)
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::null())
            .spawn()
            .ok()?;
        let mut input = child.stdin.take()?;
        let mut output = BufReader::new(child.stdout.take()?);
        let (tx, rx) = mpsc::sync_channel::<Task>(1);
        let worker = std::thread::Builder::new()
            .name("memora-translate".into())
            .spawn(move || {
                for task in rx {
                    if Instant::now() >= task.until {
                        continue;
                    }
                    let mut line = String::new();
                    if writeln!(input, "{}", serde_json::Value::String(task.text)).is_err()
                        || input.flush().is_err()
                        || !matches!(output.read_line(&mut line), Ok(1..))
                    {
                        break;
                    }
                    if let Ok(text) = serde_json::from_str::<String>(&line) {
                        let _ = task.reply.send(text);
                    }
                }
            });
        if worker.is_err() {
            let _ = child.kill();
            let _ = child.wait();
            return None;
        }
        Some(Self {
            child,
            tx,
            next: 0,
            pending: None,
        })
    }

    pub fn cancel(&mut self) {
        self.pending = None;
    }
    pub fn start(&mut self, text: &str) -> Option<Ticket> {
        self.submit(text, BUDGET)
    }
    fn submit(&mut self, text: &str, budget: Duration) -> Option<Ticket> {
        self.cancel();
        if text.len() > 1024
            || !text.chars().any(|c| ('\u{3400}'..='\u{9fff}').contains(&c))
            || memora_memory::sensitive(text)
            || !matches!(self.child.try_wait(), Ok(None))
        {
            return None;
        }
        let (reply, message) = mpsc::channel();
        let until = Instant::now() + budget;
        self.tx
            .try_send(Task {
                text: text.into(),
                until,
                reply,
            })
            .ok()?;
        Some(Ticket { until, message })
    }
    pub fn save(&mut self, project: i64, ticket: Ticket, first: CodeResults, limit: usize) -> u64 {
        self.next += 1;
        self.pending = Some((project, self.next, ticket, first, limit));
        self.next
    }
    pub fn finish(&mut self, id: i64, token: u64) -> Option<(String, CodeResults, usize, Instant)> {
        if !self
            .pending
            .as_ref()
            .is_some_and(|(p, t, ..)| *p == id && *t == token)
        {
            return None;
        }
        let (_, _, ticket, first, limit) = self.pending.take()?;
        let until = ticket.until;
        Some((Self::receive(ticket)?, first, limit, until))
    }
    pub(crate) fn receive(ticket: Ticket) -> Option<String> {
        let left = ticket.until.checked_duration_since(Instant::now())?;
        // Leave room for the independent lexical pass and visibility check.
        let text = ticket
            .message
            .recv_timeout(left.saturating_sub(Duration::from_millis(80)))
            .ok()?;
        if text.trim().is_empty() || text.len() > 1024 || memora_memory::sensitive(&text) {
            return None;
        }
        Some(text)
    }
}

/// Own the short-lived translator until the CLI has consumed its single reply.
/// Neither the HTTP host nor the CLI needs access to the other's pending state.
#[cfg(feature = "cli-translation")]
pub struct CliTranslation(Translator, Ticket);

#[cfg(feature = "cli-translation")]
impl CliTranslation {
    pub fn start(query: &str) -> Option<Self> {
        Translator::cli(query).map(|(worker, ticket)| Self(worker, ticket))
    }

    pub fn finish(self) -> Option<String> {
        let Self(_worker, ticket) = self;
        Translator::receive(ticket)
    }
}
