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
/// Skip English retrieval when the remaining adoption budget cannot cover a
/// typical lexical pass. Completed translations and finished expansions are
/// never discarded solely because the wall clock crossed the original budget.
const EXPAND_FLOOR: Duration = Duration::from_millis(25);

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

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum ExpandPlan {
    Run,
    SkipBudget,
    SkipLate,
}

pub(crate) fn plan(now: Instant, until: Instant, received: bool) -> ExpandPlan {
    // A translation that is already in hand is used for expansion. The
    // remaining-time floor only decides whether to keep waiting, never
    // whether to throw away a completed translation.
    if received {
        return ExpandPlan::Run;
    }
    match until.checked_duration_since(now) {
        Some(left) if left >= EXPAND_FLOOR => ExpandPlan::Run,
        Some(left) if left.is_zero() => ExpandPlan::SkipLate,
        Some(_) => ExpandPlan::SkipBudget,
        None => ExpandPlan::SkipLate,
    }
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
            let home = std::env::home_dir()?;
            let cache = memora_storage::cache_dir(&home);
            let python = if cfg!(windows) {
                cache.join("mt-venv/Scripts/python.exe")
            } else {
                cache.join("mt-venv/bin/python")
            };
            Self::open(python, cache.join("mt"))?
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
        let mut timer = memora_context::code::IndexTimer::start();
        let text = match ticket.until.checked_duration_since(Instant::now()) {
            Some(left) if !left.is_zero() => ticket.message.recv_timeout(left).ok()?,
            _ => ticket.message.try_recv().ok()?,
        };
        timer.lap("query.expand.translate", text.len());
        if text.trim().is_empty() || text.len() > 1024 || memora_memory::sensitive(&text) {
            timer.record("query.expand.skip", "invalid", 1, 0);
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

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::mpsc;

    #[test]
    fn remaining_budget_starts_expansion_only_when_a_lexical_pass_can_finish() {
        let start = Instant::now();
        let until = start + BUDGET;
        assert_eq!(plan(start, until, false), ExpandPlan::Run);
        assert_eq!(
            plan(until - Duration::from_millis(25), until, false),
            ExpandPlan::Run
        );
        assert_eq!(
            plan(until - Duration::from_millis(24), until, false),
            ExpandPlan::SkipBudget
        );
        assert_eq!(plan(until, until, false), ExpandPlan::SkipLate);
        assert_eq!(
            plan(until + Duration::from_millis(1), until, false),
            ExpandPlan::SkipLate
        );
    }

    #[test]
    fn received_translation_is_kept_near_or_past_the_soft_deadline() {
        let (reply, message) = mpsc::channel();
        reply.send("open file".into()).unwrap();
        let until = Instant::now() + Duration::from_millis(10);
        let ticket = Ticket { until, message };
        let text = Translator::receive(ticket).expect("near-deadline translation");
        assert_eq!(text, "open file");
        assert_eq!(
            plan(Instant::now(), until, true),
            ExpandPlan::Run,
            "a translation that arrived with less than 25 ms remaining must still expand"
        );

        let (reply, message) = mpsc::channel();
        reply.send("read snapshot".into()).unwrap();
        let until = Instant::now() - Duration::from_millis(5);
        let ticket = Ticket { until, message };
        let text = Translator::receive(ticket).expect("late translation");
        assert_eq!(text, "read snapshot");
        assert_eq!(
            plan(Instant::now(), until, true),
            ExpandPlan::Run,
            "a translation that arrived after the 300 ms deadline must still expand"
        );
        assert_eq!(plan(Instant::now(), until, false), ExpandPlan::SkipLate);
    }

    #[test]
    fn ready_translation_is_kept_after_the_deadline() {
        let (reply, message) = mpsc::channel();
        reply.send("open file".into()).unwrap();
        let ticket = Ticket {
            until: Instant::now() - Duration::from_millis(5),
            message,
        };
        assert_eq!(Translator::receive(ticket).as_deref(), Some("open file"));
    }

    #[test]
    fn missing_translation_does_not_wait_past_the_deadline() {
        let (_reply, message) = mpsc::channel::<String>();
        let ticket = Ticket {
            until: Instant::now() - Duration::from_millis(1),
            message,
        };
        let start = Instant::now();
        assert!(Translator::receive(ticket).is_none());
        assert!(start.elapsed() < Duration::from_millis(50));
    }
}
