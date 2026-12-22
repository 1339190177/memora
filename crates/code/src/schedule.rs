//! Progressive search readiness and latency-budgeted embedding batches.
//!
//! Planning constants below are cold-start stand-ins. The first measured batch
//! replaces them. They are not recall results and not a claim about a device.

use serde::Serialize;
use std::time::Duration;

/// Cold-start infer rate used before any batch returns. Replaced by measurement.
pub const CPU_INFER_TOKENS_PER_SEC: f64 = 800.0;
/// Stand-in for an accelerator that finishes a full short-summary batch well
/// under the latency budget. The first sample overwrites it.
pub const ACCELERATED_INFER_TOKENS_PER_SEC: f64 = 6_000.0;
pub const CPU_OVERHEAD: Duration = Duration::from_millis(40);
pub const ACCELERATED_OVERHEAD: Duration = Duration::from_millis(25);
/// Symbol-summary token stand-in, used only while that kind has no sample.
pub const BRIEF_TOKEN_PRIOR: f64 = 14.0;
/// Module-summary token stand-in, used only while that kind has no sample.
pub const MODULE_TOKEN_PRIOR: f64 = 47.0;
pub const MAX_BATCH_BYTES: usize = 8_192;
pub const DEFAULT_FAST_COMPLETE_SECS: f64 = 300.0;
pub const DEFAULT_BATCH_BUDGET: Duration = Duration::from_millis(250);

/// The managed Qwen tokenizer needs at most one token per UTF-8 byte
/// plus two boundary tokens per input. Check the same hard context bound
/// during batch formation and immediately before submission.
pub fn fits_embedding_context(items: usize, bytes: usize) -> bool {
    (1..=32).contains(&items) && bytes <= MAX_BATCH_BYTES - 2 * items
}

/// How far semantic coverage has progressed. Lexical search is available from
/// [`Readiness::LexicalReady`] onward. On-demand body chunks never move this.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, PartialOrd, Ord, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum Readiness {
    #[default]
    Pending,
    LexicalReady,
    HybridPartial,
    FileCoverageReady,
    ModuleCoverageReady,
    SummaryIndexComplete,
}

/// Host policy once the measured tail is long. `FastFull` waits for every
/// queued summary. `Progressive` opens search at the configured stage.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum IndexMode {
    #[default]
    FastFull,
    Progressive,
}

/// Work still waiting to be dispatched. Demand is on-demand body text and is
/// not part of any readiness stage.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize)]
pub struct QueueDepths {
    pub demand: usize,
    pub changed: usize,
    pub recent: usize,
    pub overview: usize,
    pub modules: usize,
    pub brief: usize,
}

/// Counts for one queue lifetime. An input can cover multiple logical rows.
/// Returning a batch for retry never admits the same input again.
#[derive(Clone, Copy, Debug, Default, Serialize)]
pub struct InputCounts {
    pub unique: usize,
    pub remaining: usize,
    pub reused_rows: usize,
    pub committed_rows: usize,
    pub retries: usize,
    pub discarded: usize,
}

impl InputCounts {
    pub(crate) fn admit(&mut self) {
        self.unique += 1;
        self.remaining += 1;
    }
}

#[derive(Clone, Copy, Debug, Default, Serialize)]
pub struct IndexWork {
    pub brief: InputCounts,
    pub module: InputCounts,
    pub body: InputCounts,
}

impl QueueDepths {
    pub fn saturating_add(self, other: Self) -> Self {
        Self {
            demand: self.demand.saturating_add(other.demand),
            changed: self.changed.saturating_add(other.changed),
            recent: self.recent.saturating_add(other.recent),
            overview: self.overview.saturating_add(other.overview),
            modules: self.modules.saturating_add(other.modules),
            brief: self.brief.saturating_add(other.brief),
        }
    }

    pub fn file_open(&self) -> usize {
        self.changed
            .saturating_add(self.recent)
            .saturating_add(self.overview)
    }

    pub fn summary_open(&self) -> usize {
        self.file_open()
            .saturating_add(self.modules)
            .saturating_add(self.brief)
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct BatchBudget {
    pub items: usize,
    pub bytes: usize,
    pub tokens: usize,
}

impl BatchBudget {
    pub fn legacy(items: usize, bytes: usize) -> Self {
        Self {
            items,
            bytes,
            tokens: usize::MAX,
        }
    }
}

/// One lane's measured embedding rate. `samples == 0` means the prior is still
/// in force and must not be reported as a measurement.
#[derive(Clone, Debug)]
pub struct RateModel {
    pub overhead: Duration,
    pub infer_tokens_per_sec: f64,
    pub effective_items_per_sec: f64,
    pub effective_tokens_per_sec: f64,
    pub items: f64,
    pub tokens: f64,
    pub busy: Duration,
    pub samples: u32,
}

impl RateModel {
    pub fn prior(accelerated: bool) -> Self {
        Self {
            overhead: if accelerated {
                ACCELERATED_OVERHEAD
            } else {
                CPU_OVERHEAD
            },
            infer_tokens_per_sec: if accelerated {
                ACCELERATED_INFER_TOKENS_PER_SEC
            } else {
                CPU_INFER_TOKENS_PER_SEC
            },
            effective_items_per_sec: 0.0,
            effective_tokens_per_sec: 0.0,
            items: 0.0,
            tokens: 0.0,
            busy: Duration::ZERO,
            samples: 0,
        }
    }

    pub fn observe(&mut self, items: usize, tokens: usize, elapsed: Duration) {
        if items == 0 || elapsed.is_zero() {
            return;
        }
        self.samples = self.samples.saturating_add(1);
        self.items += items as f64;
        self.tokens += tokens as f64;
        self.busy += elapsed;
        if elapsed < self.overhead {
            self.overhead = elapsed;
        }
        let elapsed_s = elapsed.as_secs_f64().max(1e-3);
        let infer_s = elapsed
            .saturating_sub(self.overhead)
            .as_secs_f64()
            .max(elapsed_s * 0.25);
        let infer = if tokens == 0 {
            self.infer_tokens_per_sec
        } else {
            tokens as f64 / infer_s
        };
        let effective_tokens = tokens as f64 / elapsed_s;
        let effective_items = items as f64 / elapsed_s;
        if self.samples == 1 {
            self.infer_tokens_per_sec = infer;
            self.effective_tokens_per_sec = effective_tokens;
            self.effective_items_per_sec = effective_items;
        } else {
            self.infer_tokens_per_sec = 0.35 * infer + 0.65 * self.infer_tokens_per_sec;
            self.effective_tokens_per_sec =
                0.35 * effective_tokens + 0.65 * self.effective_tokens_per_sec;
            self.effective_items_per_sec =
                0.35 * effective_items + 0.65 * self.effective_items_per_sec;
        }
    }

    /// `T_batch ≈ T_overhead + N_tokens / R`. Returns the token count that fits
    /// in `budget` after the fixed overhead. A budget inside the overhead
    /// still admits one token so a single item can proceed.
    pub fn token_limit(&self, budget: Duration) -> usize {
        let useful = budget.saturating_sub(self.overhead);
        if useful.is_zero() {
            return 1;
        }
        let tokens = useful.as_secs_f64() * self.infer_tokens_per_sec.max(1.0);
        tokens.max(1.0).floor() as usize
    }

    pub fn batch(&self, budget: Duration, item_ceiling: usize) -> BatchBudget {
        BatchBudget {
            items: item_ceiling.clamp(1, 32),
            bytes: MAX_BATCH_BYTES,
            tokens: self.token_limit(budget),
        }
    }
}

/// Per-item token size. Priors apply until that kind has been embedded once.
#[derive(Clone, Debug)]
pub struct KindTokens {
    brief: f64,
    brief_n: u32,
    module: f64,
    module_n: u32,
}

impl Default for KindTokens {
    fn default() -> Self {
        Self {
            brief: BRIEF_TOKEN_PRIOR,
            brief_n: 0,
            module: MODULE_TOKEN_PRIOR,
            module_n: 0,
        }
    }
}

impl KindTokens {
    pub fn observe(&mut self, kind: &str, items: usize, tokens: usize) {
        if items == 0 || tokens == 0 || kind == "body" {
            return;
        }
        let avg = tokens as f64 / items as f64;
        let (slot, n) = if kind == "module" {
            (&mut self.module, &mut self.module_n)
        } else {
            (&mut self.brief, &mut self.brief_n)
        };
        *n = n.saturating_add(1);
        if *n == 1 {
            *slot = avg;
        } else {
            *slot = 0.3 * avg + 0.7 * *slot;
        }
    }

    pub fn brief(&self) -> f64 {
        self.brief.max(1.0)
    }

    pub fn module(&self) -> f64 {
        self.module.max(1.0)
    }
}

/// Effective rates across lanes that run at the same time. Samples stay at 0
/// until a batch has actually returned.
#[derive(Clone, Debug)]
pub struct Throughput {
    pub items_per_sec: f64,
    pub tokens_per_sec: f64,
    pub overhead: Duration,
    pub samples: u32,
    pub batch_tokens: usize,
    pub kinds: KindTokens,
    pub paused: bool,
}

impl Throughput {
    /// `helper` is omitted when that process has stopped. A retained sample
    /// must not keep counting capacity that can no longer take batches.
    pub fn from_lanes(
        primary: &RateModel,
        helper: Option<&RateModel>,
        kinds: &KindTokens,
        paused: bool,
        budget: Duration,
    ) -> Self {
        let mut items = 0.0;
        let mut tokens = 0.0;
        let mut samples = 0u32;
        let mut overhead = Duration::ZERO;
        let mut measured = 0u32;
        for lane in std::iter::once(primary).chain(helper) {
            samples = samples.saturating_add(lane.samples);
            if lane.samples == 0 {
                continue;
            }
            items += lane.effective_items_per_sec;
            tokens += lane.effective_tokens_per_sec;
            overhead += lane.overhead;
            measured = measured.saturating_add(1);
        }
        let overhead = if measured == 0 {
            primary.overhead
        } else {
            overhead / measured
        };
        Self {
            items_per_sec: items,
            tokens_per_sec: tokens,
            overhead,
            samples,
            batch_tokens: primary.token_limit(budget),
            kinds: kinds.clone(),
            paused,
        }
    }

    pub fn eta_seconds(&self, depths: &QueueDepths) -> Option<f64> {
        self.seconds(depths.file_open() + depths.brief, depths.modules)
    }

    /// Seconds of embedding still left after `target` is reached.
    pub fn tail_seconds(&self, depths: &QueueDepths, target: Readiness) -> Option<f64> {
        let (brief_items, module_items) = match target {
            Readiness::ModuleCoverageReady => (depths.brief, 0),
            Readiness::SummaryIndexComplete => (0, 0),
            Readiness::FileCoverageReady => (depths.brief, depths.modules),
            Readiness::Pending | Readiness::LexicalReady | Readiness::HybridPartial => {
                (depths.file_open() + depths.brief, depths.modules)
            }
        };
        self.seconds(brief_items, module_items)
    }

    fn seconds(&self, brief_items: usize, module_items: usize) -> Option<f64> {
        if self.samples == 0 {
            return None;
        }
        let tokens =
            brief_items as f64 * self.kinds.brief() + module_items as f64 * self.kinds.module();
        if tokens <= 0.0 {
            return Some(0.0);
        }
        Some(tokens / self.tokens_per_sec.max(1.0))
    }
}

#[derive(Clone, Debug, PartialEq)]
pub struct IndexPolicy {
    pub target: Readiness,
    pub fast_complete_secs: f64,
    pub batch_budget: Duration,
}

impl Default for IndexPolicy {
    fn default() -> Self {
        Self {
            target: Readiness::FileCoverageReady,
            fast_complete_secs: DEFAULT_FAST_COMPLETE_SECS,
            batch_budget: DEFAULT_BATCH_BUDGET,
        }
    }
}

impl IndexPolicy {
    pub fn from_env() -> Self {
        let mut policy = Self::default();
        if let Ok(value) = std::env::var("MEMORA_INDEX_READY_STAGE")
            && let Some(stage) = parse_stage(&value)
        {
            policy.target = stage;
        }
        if let Ok(value) = std::env::var("MEMORA_INDEX_FAST_COMPLETE_SECS")
            && let Ok(secs) = value.parse::<f64>()
            && secs.is_finite()
            && secs >= 0.0
        {
            policy.fast_complete_secs = secs;
        }
        if let Ok(value) = std::env::var("MEMORA_INDEX_BATCH_BUDGET_MS")
            && let Ok(ms) = value.parse::<u64>()
            && (20..=5_000).contains(&ms)
        {
            policy.batch_budget = Duration::from_millis(ms);
        }
        policy
    }
}

pub fn parse_stage(value: &str) -> Option<Readiness> {
    Some(match value.trim().to_ascii_lowercase().as_str() {
        "file" | "file_coverage" | "file_coverage_ready" => Readiness::FileCoverageReady,
        "module" | "module_coverage" | "module_coverage_ready" => Readiness::ModuleCoverageReady,
        "summary" | "summary_complete" | "summary_index_complete" => {
            Readiness::SummaryIndexComplete
        }
        "lexical" | "lexical_ready" => Readiness::LexicalReady,
        "hybrid" | "hybrid_partial" => Readiness::HybridPartial,
        _ => return None,
    })
}

pub fn stage(lexical: bool, semantic: bool, depths: &QueueDepths) -> Readiness {
    if !lexical {
        return Readiness::Pending;
    }
    let file_open = depths.file_open() > 0;
    let module_open = file_open || depths.modules > 0;
    let summary_open = module_open || depths.brief > 0;
    if !summary_open {
        Readiness::SummaryIndexComplete
    } else if !module_open {
        Readiness::ModuleCoverageReady
    } else if !file_open {
        Readiness::FileCoverageReady
    } else if semantic {
        Readiness::HybridPartial
    } else {
        Readiness::LexicalReady
    }
}

/// Keep an already opened search open for this queue. A shrinking tail or a
/// noisier throughput sample must not move `phase` back to embedding.
pub fn hold_search(
    already: bool,
    policy: &IndexPolicy,
    stage: Readiness,
    tail_secs: Option<f64>,
) -> bool {
    already || release_search(policy, stage, tail_secs)
}

/// Open interactive search before the summary tail finishes.
/// A missing estimate keeps the fast full build. Completion always opens search.
pub fn release_search(policy: &IndexPolicy, stage: Readiness, tail_secs: Option<f64>) -> bool {
    if stage >= Readiness::SummaryIndexComplete {
        return true;
    }
    if stage < policy.target {
        return false;
    }
    tail_secs.is_some_and(|secs| secs > policy.fast_complete_secs)
}

pub fn index_mode(policy: &IndexPolicy, stage: Readiness, tail_secs: Option<f64>) -> IndexMode {
    if release_search(policy, stage, tail_secs) && stage < Readiness::SummaryIndexComplete {
        IndexMode::Progressive
    } else {
        IndexMode::FastFull
    }
}

/// Foreground queries and an explicit pause both stop new inference batches.
/// Filtering happens before a batch is taken, so paused work is not encoded
/// and then dropped.
pub fn admit_batch(paused: bool) -> bool {
    !paused
}

pub fn low_value_path(path: &str) -> bool {
    path.split(['/', '\\'])
        .any(|part| matches!(part, "generated" | "__generated__" | "dist" | "bundles"))
}

/// Background-tail order: query hits, then other files by centrality, then
/// generated or bundled paths. Rank is only a tie break inside a band.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub struct TailBand {
    pub band: u8,
    pub rank: usize,
}

pub fn tail_band(query_hit: bool, low_value: bool, rank: usize) -> TailBand {
    let band = if query_hit {
        0
    } else if low_value {
        2
    } else {
        1
    };
    TailBand { band, rank }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn depths(overview: usize, modules: usize, brief: usize) -> QueueDepths {
        QueueDepths {
            overview,
            modules,
            brief,
            ..QueueDepths::default()
        }
    }

    #[test]
    fn readiness_walks_coverage_and_ignores_on_demand_bodies() {
        let mut q = depths(4, 2, 9);
        q.demand = 40;
        assert_eq!(stage(false, false, &q), Readiness::Pending);
        assert_eq!(stage(true, false, &q), Readiness::LexicalReady);
        assert_eq!(stage(true, true, &q), Readiness::HybridPartial);
        q.overview = 0;
        q.demand = 80;
        assert_eq!(stage(true, true, &q), Readiness::FileCoverageReady);
        q.modules = 0;
        assert_eq!(stage(true, true, &q), Readiness::ModuleCoverageReady);
        q.brief = 0;
        assert_eq!(stage(true, false, &q), Readiness::SummaryIndexComplete);
        q.changed = 3;
        assert_eq!(stage(true, true, &q), Readiness::HybridPartial);
    }

    #[test]
    fn fast_full_build_stays_closed_until_the_tail_is_known_to_be_long() {
        let policy = IndexPolicy::default();
        let file = Readiness::FileCoverageReady;
        assert!(!release_search(
            &policy,
            Readiness::HybridPartial,
            Some(10_000.0)
        ));
        assert!(!release_search(&policy, file, None));
        assert!(!release_search(&policy, file, Some(300.0)));
        assert!(release_search(&policy, file, Some(300.1)));
        assert_eq!(
            index_mode(&policy, file, Some(300.1)),
            IndexMode::Progressive
        );
        assert_eq!(index_mode(&policy, file, Some(10.0)), IndexMode::FastFull);
        let mut finish = policy.clone();
        finish.target = Readiness::SummaryIndexComplete;
        assert!(!release_search(&finish, file, Some(10_000.0)));
        assert!(release_search(
            &policy,
            Readiness::SummaryIndexComplete,
            Some(10_000.0)
        ));
        let mut early = policy.clone();
        early.fast_complete_secs = 0.0;
        assert!(release_search(&early, file, Some(0.1)));
        assert!(!release_search(&early, file, Some(0.0)));
    }

    #[test]
    fn stage_names_round_trip_the_rollback_switch() {
        assert_eq!(
            parse_stage("summary_complete"),
            Some(Readiness::SummaryIndexComplete)
        );
        assert_eq!(
            parse_stage(" FILE_COVERAGE_READY "),
            Some(Readiness::FileCoverageReady)
        );
        assert_eq!(
            parse_stage("module_coverage"),
            Some(Readiness::ModuleCoverageReady)
        );
        assert_eq!(parse_stage("lexical"), Some(Readiness::LexicalReady));
        assert_eq!(
            parse_stage("hybrid_partial"),
            Some(Readiness::HybridPartial)
        );
        assert_eq!(parse_stage("gpu"), None);
    }

    #[test]
    fn embedding_context_includes_every_input_boundary() {
        for items in [1, 8, 32] {
            let bytes = 8192 - 2 * items;
            assert!(fits_embedding_context(items, bytes));
            assert!(!fits_embedding_context(items, bytes + 1));
        }
        assert!(!fits_embedding_context(0, 0));
        assert!(!fits_embedding_context(33, 1));
    }

    #[test]
    fn latency_budget_shrinks_slow_batches_and_keeps_a_floor() {
        let cpu = RateModel::prior(false);
        let fast = RateModel::prior(true);
        let budget = Duration::from_millis(250);
        assert_eq!(cpu.token_limit(budget), 168);
        assert_eq!(fast.token_limit(budget), 1_350);
        assert_eq!(cpu.token_limit(Duration::from_millis(40)), 1);
        assert_eq!(cpu.token_limit(Duration::from_millis(10)), 1);
        assert!(fast.token_limit(budget) > cpu.token_limit(budget));

        let mut slow = cpu.clone();
        slow.observe(8, 112, Duration::from_millis(800));
        assert_eq!(slow.samples, 1);
        assert!(slow.token_limit(budget) < 168);
        assert!(slow.effective_items_per_sec < 20.0);
        let before = slow.infer_tokens_per_sec;
        slow.observe(4, 56, Duration::from_millis(200));
        assert!(slow.infer_tokens_per_sec > before);

        let mut quick = fast.clone();
        quick.observe(32, 448, Duration::from_millis(20));
        assert!(quick.overhead <= Duration::from_millis(20));
        assert!(quick.token_limit(budget) >= 1_350);
    }

    #[test]
    fn eta_uses_measured_throughput_and_kind_priors_until_observed() {
        let mut kinds = KindTokens::default();
        let mut lane = RateModel::prior(false);
        let idle = Throughput::from_lanes(&lane, None, &kinds, false, DEFAULT_BATCH_BUDGET);
        let backlog = depths(0, 10, 100);
        assert!(idle.eta_seconds(&backlog).is_none());
        lane.observe(10, 140, Duration::from_millis(1_000));
        let live = Throughput::from_lanes(&lane, None, &kinds, false, DEFAULT_BATCH_BUDGET);
        let eta = live.eta_seconds(&backlog).unwrap();
        let expected =
            (100.0 * BRIEF_TOKEN_PRIOR + 10.0 * MODULE_TOKEN_PRIOR) / lane.effective_tokens_per_sec;
        assert!((eta - expected).abs() < 1e-6);
        let tail = live
            .tail_seconds(&backlog, Readiness::ModuleCoverageReady)
            .unwrap();
        assert!(tail < eta);
        kinds.observe("module", 2, 120);
        assert!((kinds.module() - 60.0).abs() < 1e-6);
        kinds.observe("body", 4, 400);
        assert_eq!(kinds.module_n, 1);
        kinds.observe("brief", 4, 40);
        assert!((kinds.brief() - 10.0).abs() < 1e-6);
    }

    #[test]
    fn parallel_lanes_add_effective_throughput() {
        let mut primary = RateModel::prior(true);
        let mut cpu = RateModel::prior(false);
        primary.observe(32, 448, Duration::from_millis(80));
        cpu.observe(4, 56, Duration::from_millis(200));
        let both = Throughput::from_lanes(
            &primary,
            Some(&cpu),
            &KindTokens::default(),
            false,
            DEFAULT_BATCH_BUDGET,
        );
        assert!(
            (both.items_per_sec - (primary.effective_items_per_sec + cpu.effective_items_per_sec))
                .abs()
                < 1e-6
        );
        assert_eq!(both.samples, 2);
        let paused = Throughput::from_lanes(
            &primary,
            Some(&cpu),
            &KindTokens::default(),
            true,
            DEFAULT_BATCH_BUDGET,
        );
        assert!(paused.paused);
        assert!(!admit_batch(true));
        assert!(admit_batch(false));
        let stopped = RateModel::prior(false);
        let alone = Throughput::from_lanes(
            &primary,
            None,
            &KindTokens::default(),
            false,
            DEFAULT_BATCH_BUDGET,
        );
        assert!((alone.items_per_sec - primary.effective_items_per_sec).abs() < 1e-6);
        assert!(alone.items_per_sec < both.items_per_sec);
        assert_eq!(stopped.samples, 0);
        let policy = IndexPolicy::default();
        let file = Readiness::FileCoverageReady;
        assert!(hold_search(false, &policy, file, Some(400.0)));
        assert!(hold_search(true, &policy, file, Some(10.0)));
        assert!(!hold_search(false, &policy, file, Some(10.0)));
    }

    #[test]
    fn tail_order_prefers_query_hits_over_generated_files() {
        let hot = tail_band(true, false, 50);
        let central = tail_band(false, false, 1);
        let plain = tail_band(false, false, 20);
        let generated = tail_band(false, true, 0);
        assert!(hot < central);
        assert!(central < plain);
        assert!(plain < generated);
        assert!(low_value_path("generated/api.rs"));
        assert!(low_value_path(r"pkg\__generated__\client.rs"));
        assert!(low_value_path("web/dist/app.js"));
        assert!(!low_value_path("src/generate.rs"));
    }
}
