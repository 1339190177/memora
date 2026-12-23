//! Measured diversity and bounded pair protection for opt-in task evidence.
use super::{
    Anchor, Candidate, ContextEnvelope, EvidenceRef, EvidenceSource, ProviderResult, digest,
};
use anyhow::{Result, ensure};
use memora_code::{Compact, TaskPlan, token_count};
use serde_json::json;
use std::collections::{HashSet, VecDeque};
use std::ops::Range;

pub(super) struct BudgetAllocator {
    pub(super) bytes: usize,
    pub(super) tokens: Option<usize>,
}

impl BudgetAllocator {
    pub(super) fn new(bytes: usize, tokens: Option<usize>) -> Result<Self> {
        ensure!(
            (1024..=65536).contains(&bytes),
            "expected budget 1024..65536 bytes"
        );
        ensure!(
            tokens.is_none_or(|n| (512..=32768).contains(&n)),
            "expected budget_tokens 512..32768"
        );
        Ok(Self { bytes, tokens })
    }

    fn fits(&self, output: &mut ContextEnvelope) -> Result<bool> {
        loop {
            let wire = serde_json::to_string(output)?;
            if wire.len() == output.used_bytes {
                return Ok(wire.len() <= self.bytes
                    && self.tokens.is_none_or(|limit| token_count(&wire) <= limit));
            }
            output.used_bytes = wire.len();
        }
    }

    /// Use the native planner's whole-function promotion and measured
    /// independent competing blocks. This is a provider materialization
    /// ceiling, not a fixed line or source share of the final envelope.
    pub(super) fn plan_code(
        &self,
        source: &mut TaskPlan,
        head: Option<&str>,
    ) -> Result<(Range<usize>, Vec<Candidate>)> {
        source.prioritize_functions(self.bytes, self.tokens, |page| {
            let data = records(page, head);
            let wire = serde_json::to_string(&data)?;
            Ok((wire.len(), self.tokens.map_or(0, |_| token_count(&wire))))
        })?;
        let measure = |range: Range<usize>| -> Result<Option<Vec<Candidate>>> {
            let records = records(source.page(range)?, head);
            // Mirrors the navigation session's hard interval safety limit.
            if records.len() > 256 {
                return Ok(None);
            }
            let wire = serde_json::to_string(&records)?;
            Ok(
                (wire.len() <= self.bytes && self.tokens.is_none_or(|t| token_count(&wire) <= t))
                    .then_some(records),
            )
        };
        let mut start = 0;
        while start < source.lines().min(64) && measure(start..start + 1)?.is_none() {
            start += 1;
        }
        let mut low = start;
        let mut high = source.lines();
        while low < high {
            let mid = (low + high).div_ceil(2);
            if measure(start..mid)?.is_some() {
                low = mid;
            } else {
                high = mid - 1;
            }
        }
        let end = source.complete_end(start..low);
        if end < low
            && let Some(records) = measure(start..end)?
        {
            return Ok((start..end, records));
        }
        Ok((start..low, measure(start..low)?.unwrap_or_default()))
    }

    /// Reserve one proof pair per relevant source when it fits alongside
    /// measured representatives of other live sources, not a fixed share.
    /// A failed reservation restores the exact original candidate order.
    fn protect_pairs(
        &self,
        output: &mut ContextEnvelope,
        batches: &mut [ProviderResult],
    ) -> Result<()> {
        for source in [EvidenceSource::Code, EvidenceSource::Knowledge] {
            let Some(index) = batches.iter().position(|b| b.coverage.source == source) else {
                continue;
            };
            let Some((first, second)) = evidence_pair(source, &batches[index].items) else {
                continue;
            };
            // Pick the highest ranked individually affordable record of every
            // other active, still uncovered source before pricing the pair.
            let mut contenders = Vec::new();
            for (j, batch) in batches.iter().enumerate() {
                if j == index || output.providers[j].selected != 0 {
                    continue;
                }
                for item in &batch.items {
                    output.evidence.push(item.clone());
                    output.providers[j].selected += 1;
                    output.providers[j].budget_omitted -= 1;
                    let fits = self.fits(output)?;
                    output.evidence.pop();
                    output.providers[j].selected -= 1;
                    output.providers[j].budget_omitted += 1;
                    if fits {
                        contenders.push((j, item.clone()));
                        break;
                    }
                }
            }
            let items = &mut batches[index].items;
            let right = items.remove(second).expect("pair right index");
            let left = items.remove(first).expect("pair left index");
            output.evidence.extend([left, right]);
            output.providers[index].selected += 2;
            output.providers[index].budget_omitted -= 2;
            let paired = output.evidence.len();
            for (j, item) in &contenders {
                output.evidence.push(item.clone());
                output.providers[*j].selected += 1;
                output.providers[*j].budget_omitted -= 1;
            }
            let pair_fits = self.fits(output)?;
            output.evidence.truncate(paired);
            for (j, _) in contenders {
                output.providers[j].selected -= 1;
                output.providers[j].budget_omitted += 1;
            }
            if pair_fits {
                output.protected_pairs += 1;
            } else {
                let right = output.evidence.pop().expect("pair right item");
                let left = output.evidence.pop().expect("pair left item");
                items.insert(first, left);
                items.insert(second, right);
                output.providers[index].selected -= 2;
                output.providers[index].budget_omitted += 2;
            }
        }
        Ok(())
    }

    fn select(&self, output: &mut ContextEnvelope, index: usize, item: Candidate) -> Result<bool> {
        output.evidence.push(item);
        output.providers[index].selected += 1;
        output.providers[index].budget_omitted -= 1;
        if self.fits(output)? {
            Ok(true)
        } else {
            output.evidence.pop();
            output.providers[index].selected -= 1;
            output.providers[index].budget_omitted += 1;
            Ok(false)
        }
    }

    pub(super) fn pack(
        &self,
        output: &mut ContextEnvelope,
        batches: &mut [ProviderResult],
    ) -> Result<()> {
        let mut seen = HashSet::new();
        for batch in &mut *batches {
            let coverage = &mut batch.coverage;
            batch
                .items
                .retain(|candidate| seen.insert(candidate.reference.clone()));
            coverage.deduplicated =
                coverage.candidates - coverage.filtered_unverifiable - batch.items.len();
            coverage.budget_omitted = batch.items.len();
            output.providers.push(coverage.clone());
        }
        ensure!(self.fits(output)?, "task evidence metadata exceeds budget");
        if output.review.is_some() {
            self.protect_pairs(output, batches)?;
            if output.protected_pairs > 0 {
                // Give sources priced into reservations their first record
                // before adding a third record to an already covered source.
                for (i, batch) in batches.iter_mut().enumerate() {
                    if output.providers[i].selected != 0 {
                        continue;
                    }
                    while let Some(item) = batch.items.pop_front() {
                        if self.select(output, i, item)? {
                            break;
                        }
                    }
                }
            }
        }
        // At most one candidate per source per round. This preserves each
        // provider's ranking without pretending raw source scores are comparable.
        while batches.iter().any(|batch| !batch.items.is_empty()) {
            for (index, batch) in batches.iter_mut().enumerate() {
                let Some(item) = batch.items.pop_front() else {
                    continue;
                };
                self.select(output, index, item)?;
            }
        }
        ensure!(self.fits(output)?, "task evidence exceeds budget");
        Ok(())
    }
}

fn evidence_pair(source: EvidenceSource, items: &VecDeque<Candidate>) -> Option<(usize, usize)> {
    for (a, item) in items.iter().enumerate() {
        // Prefer actual test-call source over another production caller when
        // both refer to this specific changed symbol.
        let b = match source {
            EvidenceSource::Code if item.kind == "changed_symbol" => {
                let symbol = item.excerpt["symbol"].as_str()?;
                items.iter().enumerate().skip(a + 1)
                    .filter(|(_, c)| matches!(&c.reference.anchor, Anchor::CodeEdge { to, .. } if to == symbol))
                    .min_by_key(|(_, c)| c.kind != "test_call")
                    .map(|(i, _)| i)
            }
            EvidenceSource::Knowledge if item.kind == "rule" => items
                .iter()
                .enumerate()
                .skip(a + 1)
                .find(|(_, c)| {
                    c.kind == "relation"
                        && (c.excerpt["from"].as_str() == Some(&item.reference.record)
                            || c.excerpt["to"].as_str() == Some(&item.reference.record))
                })
                .map(|(i, _)| i),
            _ => None,
        };
        if let Some(b) = b {
            return Some((a, b));
        }
    }
    None
}

fn records(page: Compact, head: Option<&str>) -> Vec<Candidate> {
    let mut items = Vec::new();
    for file in page.entries {
        let kind = file.category();
        for range in file.ranges {
            items.push(Candidate {
                reference: EvidenceRef {
                    provider: EvidenceSource::Code,
                    record: file.path.clone(),
                    revision: head.unwrap_or("unborn").into(),
                    digest: Some(digest(&range.text)),
                    anchor: Anchor::Lines {
                        start: range.start,
                        end: range.end,
                    },
                },
                kind: kind.into(),
                provenance: "working_tree",
                rank: items.len() + 1,
                excerpt: json!(range.text),
                handle: Some(range.handle),
            });
        }
    }
    items
}
