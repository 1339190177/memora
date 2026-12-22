//! Paired replay of committed batches. See eval/indexing/eta/README.md.
use super::{QueueDepths, Readiness, eta::WallEta};
use anyhow::{Result, ensure};
use memora_code::schedule::{self, IndexPolicy, IndexWork, KindTokens, RateModel, Throughput};
use std::time::{Duration, Instant};

struct Sample<'a> {
    at: f64,
    kind: &'a str,
    inputs: usize,
    tokens: usize,
    infer: Duration,
}

#[derive(Default)]
struct Score {
    initial: Option<f64>,
    previous: Option<bool>,
    crossings: usize,
    opened: Option<f64>,
    errors: Vec<f64>,
    wrong: usize,
}

impl Score {
    fn update(&mut self, policy: &IndexPolicy, predicted: f64, remaining: f64, sample: bool) {
        let long = predicted > policy.fast_complete_secs;
        self.initial.get_or_insert(predicted);
        if self.previous.replace(long).is_some_and(|p| p != long) {
            self.crossings += 1;
        }
        if schedule::hold_search(
            self.opened.is_some(),
            policy,
            policy.target,
            Some(predicted),
        ) {
            self.opened.get_or_insert(remaining);
        }
        if sample {
            self.errors.push((predicted - remaining).abs());
            self.wrong += usize::from(long != (remaining > policy.fast_complete_secs));
        }
    }

    fn report(mut self, name: &str, threshold: f64, actual: f64) {
        self.errors.sort_by(f64::total_cmp);
        let n = self.errors.len();
        let mae = self.errors.iter().sum::<f64>() / n as f64;
        let p95 = self.errors[(95 * n).div_ceil(100) - 1];
        println!(
            "SCORE {name} {threshold} {actual:.2} {:.2} {mae:.2} {p95:.2} {} {n} {} {} {:.2}",
            self.initial.unwrap(),
            self.wrong,
            self.crossings,
            usize::from(self.opened.is_some()),
            self.opened.unwrap_or_default()
        );
    }
}

fn compare(rows: &[Sample<'_>], threshold: f64, eligible_at: f64) {
    let policy = IndexPolicy {
        fast_complete_secs: threshold,
        target: Readiness::FileCoverageReady,
        ..Default::default()
    };
    let mut d = QueueDepths::default();
    for r in rows {
        if r.kind == "brief" {
            d.brief += r.inputs;
        } else {
            d.modules += r.inputs;
        }
    }
    let mut lane = RateModel::prior(true);
    let mut kinds = KindTokens::default();
    let mut wall = WallEta::default();
    let start = Instant::now();
    wall.start(None, start);
    let end = rows.last().unwrap().at;
    let mut next = eligible_at;
    let mut actual = None;
    let mut legacy = Score::default();
    let mut calibrated = Score::default();
    for r in rows {
        lane.observe(r.inputs, r.tokens, r.infer);
        kinds.observe(r.kind, r.inputs, r.tokens);
        wall.commit(r.kind, r.inputs, start + Duration::from_secs_f64(r.at));
        if r.kind == "brief" {
            d.brief -= r.inputs;
        } else {
            d.modules -= r.inputs;
        }
        if r.at < eligible_at || d.summary_open() == 0 {
            continue;
        }
        let mut work = IndexWork::default();
        work.brief.remaining = d.brief;
        work.module.remaining = d.modules;
        let remaining = end - r.at;
        actual.get_or_insert(remaining);
        let sample = r.at >= next;
        if sample {
            next = r.at.floor() + 1.;
        }
        let old = Throughput::from_lanes(&lane, None, &kinds, false, policy.batch_budget);
        legacy.update(
            &policy,
            old.tail_seconds(&d, policy.target).unwrap(),
            remaining,
            sample,
        );
        calibrated.update(
            &policy,
            wall.estimate(work, d, policy.target).1.unwrap(),
            remaining,
            sample,
        );
    }
    legacy.report("legacy", threshold, actual.unwrap());
    calibrated.report("wall", threshold, actual.unwrap());
}

#[test]
#[ignore = "requires a recorded MEMORA_ETA_TRACE"]
fn replay_eta() -> Result<()> {
    let data = std::fs::read_to_string(std::env::var("MEMORA_ETA_TRACE")?)?;
    let mut rows = Vec::new();
    let mut last = 0.;
    let mut foreground = 0.;
    let mut queries = 0;
    let mut unique = 0usize;
    let mut logical = 0usize;
    for line in data.lines().filter(|l| l.starts_with("ETA ")) {
        let fields: Vec<_> = line.split_whitespace().collect();
        ensure!(fields.len() == 8 && matches!(fields[2], "brief" | "module"));
        let at = fields[1].parse::<f64>()? / 1000.;
        let inputs = fields[3].parse::<usize>()?;
        ensure!(at > last && inputs > 0);
        last = at;
        unique += inputs;
        logical += fields[4].parse::<usize>()?;
        let fg = fields[7].parse::<f64>()?;
        foreground += fg / 1000.;
        queries += usize::from(fg > 0.);
        rows.push(Sample {
            at,
            kind: fields[2],
            inputs,
            tokens: fields[5].parse()?,
            infer: Duration::from_secs_f64(fields[6].parse::<f64>()? / 1000.),
        });
    }
    println!(
        "TRACE {last:.2}s {unique} inputs {logical} rows {queries} queries {foreground:.2}s foreground"
    );
    // No edits or demand batches in this capture. The last overview
    // immediately before the first module marks file coverage.
    if std::env::var_os("MEMORA_ETA_FROM_FILE").is_some() {
        let i = rows.iter().position(|r| r.kind == "module").unwrap_or(0);
        ensure!(i > 0, "missing file-to-module transition");
        compare(&rows, 300., rows[i - 1].at);
        return Ok(());
    }
    for (threshold, end) in [(60., 65.), (60., 75.), (300., 305.), (300., 315.)] {
        ensure!(last >= end, "short trace");
        let i = rows.partition_point(|r| r.at < end);
        compare(&rows[..=i], threshold, 10.);
    }
    Ok(())
}
