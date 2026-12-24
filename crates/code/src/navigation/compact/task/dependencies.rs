//! Finish a resolved direct call using verified coordinates from the source plan.
use super::*;
use std::collections::BTreeMap;

#[derive(Clone, Copy, Eq, Ord, PartialEq, PartialOrd)]
struct Span {
    file: usize,
    start: usize,
    end: usize,
}

impl Span {
    fn lines(self) -> impl Iterator<Item = (usize, usize)> {
        (self.start..=self.end).map(move |line| (self.file, line))
    }

    fn covered(self, coords: &HashSet<(usize, usize)>) -> bool {
        self.end - self.start < coords.len() && self.lines().all(|p| coords.contains(&p))
    }
}

pub(super) struct DirectCalls {
    caller: Span,
    targets: Vec<Span>,
}

pub(super) fn direct_calls(plan: &Plan, result: &Results) -> Option<DirectCalls> {
    let lead = result
        .hits
        .iter()
        .find(|hit| hit.location.kind == "function")?;
    let verified = |loc: &crate::Location| {
        let hash = result.checked.get(&loc.path)?.as_ref()?;
        let file = plan
            .files
            .iter()
            .position(|f| f.path == loc.path && f.hash == *hash)?;
        (loc.kind == "function"
            && loc.start > 0
            && loc.end >= loc.start
            && loc.end <= plan.files[file].lines.len())
        .then_some(Span {
            file,
            start: loc.start,
            end: loc.end,
        })
    };
    let caller = verified(&lead.location)?;
    let mut sites = BTreeMap::new();
    for link in &lead.callees {
        let mut record = |line, resolution: Option<&str>, confidence| {
            if (caller.start..=caller.end).contains(&line) {
                let target = (crate::relation_provenance(resolution, confidence)
                    == crate::Provenance::Extracted)
                    .then(|| verified(link))
                    .flatten();
                sites
                    .entry(line)
                    .and_modify(|seen| {
                        if *seen != target {
                            *seen = None;
                        }
                    })
                    .or_insert(target);
            }
        };
        if link.call_sites.is_empty() {
            if let Some(line) = link.call_line {
                record(
                    line,
                    link.resolution.as_deref(),
                    link.confidence.map(f64::from),
                );
            }
        } else {
            for site in &link.call_sites {
                record(site.line, site.resolution.as_deref(), site.confidence);
            }
        }
    }
    let mut seen = BTreeSet::new();
    let targets: Vec<_> = sites
        .into_values()
        .flatten()
        .filter(|target| *target != caller && seen.insert(*target))
        .collect();
    (!targets.is_empty()).then_some(DirectCalls { caller, targets })
}

impl TaskPlan {
    /// Keep complete definitions, existing call evidence, and the first
    /// source record. Only trade whole trailing blocks for a direct callee.
    pub fn prefer_direct_dependency(
        &mut self,
        selected: Range<usize>,
        mut fits: impl FnMut(Compact, usize) -> Result<bool>,
    ) -> Result<Range<usize>> {
        let Some(calls) = &self.direct_calls else {
            return Ok(selected);
        };
        let coords = self
            .order
            .get(selected.clone())
            .context("invalid task selection")?;
        let covered: HashSet<_> = coords.iter().copied().collect();
        if !calls.caller.covered(&covered) {
            return Ok(selected);
        }
        // Lines skipped before the first admissible source block stay out.
        let available: HashSet<_> = self.order[selected.start..].iter().copied().collect();
        let candidates: Vec<_> = calls
            .targets
            .iter()
            .filter(|span| !span.covered(&covered) && span.covered(&available))
            .collect();
        if candidates.is_empty() {
            return Ok(selected);
        }

        let first_file = coords[0].0;
        let mut first_line = coords
            .iter()
            .filter(|p| p.0 == first_file)
            .map(|p| p.1)
            .min()
            .unwrap();
        let mut fixed = HashSet::from([coords[0]]);
        while covered.contains(&(first_file, first_line)) {
            fixed.insert((first_file, first_line));
            first_line += 1;
        }
        fixed.extend(calls.caller.lines());
        for target in &calls.targets {
            fixed.extend(target.lines().filter(|line| covered.contains(line)));
        }
        for def in &self.functions {
            let (start, end) = def.declaration;
            let span = Span {
                file: def.file,
                start,
                end,
            };
            if span.covered(&covered) {
                fixed.extend(span.lines());
            }
        }
        for item in &self.plan.items {
            if matches!(
                item.origin,
                Origin::Explicit | Origin::Companion | Origin::Graph
            ) {
                fixed.extend(
                    (item.start..=item.end)
                        .map(|line| (item.file, line))
                        .filter(|point| covered.contains(point)),
                );
            }
        }
        let fixed_end = selected.start
            + coords
                .iter()
                .rposition(|point| {
                    fixed.contains(point)
                        || super::super::super::category(&self.plan.files[point.0].path) != "code"
                })
                .unwrap()
            + 1;
        let mut best = None;
        let mut best_end = fixed_end;
        for span in candidates {
            let add: Vec<_> = span
                .lines()
                .filter(|point| !covered.contains(point))
                .collect();
            for kept_end in std::iter::once(selected.end).chain(
                self.boundaries
                    .iter()
                    .rev()
                    .copied()
                    .filter(|&end| end < selected.end && end >= fixed_end),
            ) {
                if kept_end < best_end || (best.is_some() && kept_end == best_end) {
                    break;
                }
                let mut probe = self.order[selected.start..kept_end].to_vec();
                probe.extend(&add);
                if fits(self.plan.render(&probe)?, probe.len())? {
                    best_end = kept_end;
                    best = Some(add);
                    break;
                }
            }
            if best_end == selected.end {
                break;
            }
        }
        let Some(add) = best else { return Ok(selected) };
        let added: HashSet<_> = add.iter().copied().collect();
        let mut order = self.order[..best_end].to_vec();
        order.extend(add);
        let end = order.len();
        let mut boundaries: Vec<_> = self
            .boundaries
            .iter()
            .copied()
            .take_while(|&n| n < best_end)
            .collect();
        boundaries.push(best_end);
        boundaries.push(end);
        let mut from = best_end;
        for to in self.boundaries.iter().copied().filter(|&n| n > best_end) {
            order.extend(
                self.order[from..to]
                    .iter()
                    .filter(|point| !added.contains(point)),
            );
            if *boundaries.last().unwrap() < order.len() {
                boundaries.push(order.len());
            }
            from = to;
        }
        debug_assert_eq!(self.order.len(), order.len());
        self.order = order;
        self.boundaries = boundaries;
        Ok(selected.start..end)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_direct_dependency_cannot_bring_back_a_skipped_source_line() -> Result<()> {
        let mut page = TaskPlan {
            snapshot: None,
            source_first: false,
            plan: Plan {
                head: None,
                id: String::new(),
                project: ".".into(),
                files: vec![File {
                    path: "main.py".into(),
                    hash: "fixture".into(),
                    lines: vec![
                        "oversized".into(),
                        "def caller():".into(),
                        "    helper()".into(),
                    ],
                }],
                items: vec![],
                limit: 1,
                semantic: false,
                offline: false,
            },
            order: vec![(0, 1), (0, 2), (0, 3)],
            boundaries: vec![1, 3],
            functions: vec![],
            direct_calls: Some(DirectCalls {
                caller: Span {
                    file: 0,
                    start: 2,
                    end: 3,
                },
                targets: vec![Span {
                    file: 0,
                    start: 1,
                    end: 1,
                }],
            }),
            files: vec![],
            symbols: vec![],
        };
        assert_eq!(
            page.prefer_direct_dependency(1..3, |_, _| panic!(
                "skipped source reached the budget check"
            ))?,
            1..3
        );
        assert_eq!(page.order, [(0, 1), (0, 2), (0, 3)]);
        Ok(())
    }
}
