//! A checked-out call site and its resolved definition compete as one unit.
use super::*;
use crate::search::CallPosition;
use rusqlite::params;
use tree_sitter::Parser;

type Coord = (usize, usize);
type Span = (usize, usize, usize);

struct SourceCall {
    start: usize,
    end: usize,
    column: usize,
}

pub(super) struct AnchoredCall {
    site: Span,
    caller: Span,
    callee: Span,
    definitions: Vec<Span>,
}

fn lines((file, start, end): Span) -> impl Iterator<Item = Coord> {
    (start..=end).map(move |line| (file, line))
}

fn verified(
    plan: &mut Plan,
    allowed: &HashSet<String>,
    result: &Results,
    loc: &crate::Location,
) -> Result<Option<Span>> {
    if loc.kind != "function" || loc.start == 0 || loc.end < loc.start {
        return Ok(None);
    }
    let Some(hash) = result.checked.get(&loc.path).and_then(Option::as_deref) else {
        return Ok(None);
    };
    let Some(file) = plan.file(allowed, &loc.path, Some(hash))? else {
        return Ok(None);
    };
    Ok((loc.end <= plan.files[file].lines.len()).then_some((file, loc.start, loc.end)))
}

fn call_lines(file: &File, row: usize, body: (usize, usize)) -> Option<SourceCall> {
    let mut parser = Parser::new();
    let grammar = crate::parse::grammar(Path::new(&file.path))?;
    parser.set_language(&grammar).ok()?;
    let tree = parser.parse(file.lines.join("\n"), None)?;
    let mut stack = vec![tree.root_node()];
    let mut found = None;
    while let Some(node) = stack.pop() {
        if !(node.start_position().row..=node.end_position().row).contains(&row) {
            continue;
        }
        let target =
            crate::parse::call_target_ident(node).or_else(|| crate::lang::call_target_ident(node));
        if let Some(target) = target.filter(|target| target.start_position().row == row) {
            if found.is_some() || node.has_error() {
                return None;
            }
            let first = node.start_position().row + 1;
            let last = node.end_position().row + usize::from(node.end_position().column > 0);
            if last < first || first < body.0 || last > body.1 {
                return None;
            }
            found = Some(SourceCall {
                start: first,
                end: last,
                column: target.start_position().column + 1,
            });
        } else if target.is_none()
            && node.start_position().row == row
            && matches!(
                node.kind(),
                "call"
                    | "call_expression"
                    | "method_invocation"
                    | "new_expression"
                    | "macro_invocation"
            )
        {
            // A callable expression may lack a simple identifier and have
            // no indexable target. It still makes the line ambiguous.
            return None;
        }
        stack.extend(node.named_children(&mut node.walk()));
    }
    found
}

fn call_at(
    index: &CodeIndex<'_>,
    owner: &crate::Location,
    digest: &str,
    line: usize,
    column: usize,
) -> Result<Option<(crate::Location, String)>> {
    let mut stmt = index.db.prepare_cached(
        "SELECT g.path,t.qualified,t.kind,t.first_line,t.last_line,g.digest,c.resolution,c.confidence,c.col
         FROM code_file f JOIN code_symbol s ON s.file=f.id JOIN code_call c ON c.caller=s.id
         LEFT JOIN code_symbol t ON t.id=c.target LEFT JOIN code_file g ON g.id=t.file AND g.project=f.project
         WHERE f.project=?1 AND f.path=?2 AND f.digest=?3 AND s.qualified=?4
           AND s.first_line=?5 AND s.last_line=?6 AND c.line=?7
         LIMIT 2",
    )?;
    let Ok(line) = i64::try_from(line) else {
        return Ok(None);
    };
    let mut rows = stmt.query(params![
        index.project,
        owner.path,
        digest,
        owner.name,
        owner.start as i64,
        owner.end as i64,
        line
    ])?;
    let Some(row) = rows.next()? else {
        return Ok(None);
    };
    let Some(path) = row.get::<_, Option<String>>(0)? else {
        return Ok(None);
    };
    let resolution: Option<String> = row.get(6)?;
    let confidence: Option<f64> = row.get(7)?;
    if row.get::<_, i64>(8)? != column as i64
        || row.get_ref(2)?.as_str()? != "function"
        || crate::relation_provenance(resolution.as_deref(), confidence)
            != crate::Provenance::Extracted
    {
        return Ok(None);
    }
    let target = crate::Location {
        path,
        name: row.get(1)?,
        kind: row.get(2)?,
        start: row.get::<_, i64>(3)? as usize,
        end: row.get::<_, i64>(4)? as usize,
        call_sites: vec![],
        call_line: None,
        resolution,
        confidence: confidence.map(|x| x as f32),
    };
    let hash = row.get(5)?;
    Ok(rows.next()?.is_none().then_some((target, hash)))
}

impl AnchoredCall {
    pub(super) fn find(
        index: &CodeIndex<'_>,
        plan: &mut Plan,
        allowed: &HashSet<String>,
        result: &Results,
        position: &CallPosition<'_>,
    ) -> Result<Option<Self>> {
        if result.literal_only {
            return Ok(None);
        }
        let containing: Vec<_> = result
            .hits
            .iter()
            .filter(|hit| {
                let loc = &hit.location;
                loc.kind == "function"
                    && loc.path == position.path
                    && (loc.start..=loc.end).contains(&position.line)
            })
            .collect();
        let Some(owner) = containing
            .iter()
            .min_by_key(|hit| hit.location.end - hit.location.start)
        else {
            return Ok(None);
        };
        let (start, end) = (owner.location.start, owner.location.end);
        if containing.iter().any(|hit| {
            hit.location.start > start
                || hit.location.end < end
                || (hit.location.start, hit.location.end) == (start, end)
                    && hit.location.name != owner.location.name
        }) {
            return Ok(None);
        }
        let Some((caller, _, _)) = verified(plan, allowed, result, &owner.location)? else {
            return Ok(None);
        };
        let Some(site) = call_lines(&plan.files[caller], position.line - 1, (start, end)) else {
            return Ok(None);
        };

        // Look up the exact site before truncating the graph to a hit preview.
        let target = call_at(
            index,
            &owner.location,
            &plan.files[caller].hash,
            position.line,
            site.column,
        )?;
        let Some((loc, hash)) = target else {
            return Ok(None);
        };
        if loc.path == position.path || !position.permits(&loc.path, &loc.name) {
            return Ok(None);
        }
        let Some(file) = plan.file(allowed, &loc.path, Some(&hash))? else {
            return Ok(None);
        };
        if loc.start == 0 || loc.start > loc.end || loc.end > plan.files[file].lines.len() {
            return Ok(None);
        }
        let mut definitions = Vec::new();
        for hit in &result.hits {
            let loc = &hit.location;
            // Only declarations from files already in the ordinary plan can be complete there.
            if loc.kind == "function"
                && loc.start > 0
                && loc.end >= loc.start
                && let Some(i) = plan.files.iter().position(|f| {
                    f.path == loc.path
                        && result.checked.get(&f.path).and_then(Option::as_ref) == Some(&f.hash)
                })
                && loc.end <= plan.files[i].lines.len()
            {
                definitions.push((i, loc.start, loc.end));
            }
        }
        Ok(Some(Self {
            site: (caller, site.start, site.end),
            caller: (caller, start, end),
            callee: (file, loc.start, loc.end),
            definitions,
        }))
    }
}

fn add_range(
    points: &mut Vec<Coord>,
    seen: &mut HashSet<Coord>,
    span: Span,
    fits: &mut impl FnMut(&[Coord]) -> Result<bool>,
) -> Result<()> {
    let prior = points.len();
    points.extend(lines(span).filter(|point| !seen.contains(point)));
    if points.len() > prior {
        if fits(points)? {
            seen.extend(&points[prior..]);
        } else {
            points.truncate(prior);
        }
    }
    Ok(())
}

impl TaskPlan {
    /// Fit the requested call and definition as a pair. Refill with complete
    /// definitions and ranked source ranges using the final response cost.
    pub fn prefer_anchored_call(
        &mut self,
        selected: Range<usize>,
        mut fits: impl FnMut(Compact, usize) -> Result<bool>,
    ) -> Result<Range<usize>> {
        let Some(call) = self.anchored_call.as_ref() else {
            return Ok(selected);
        };
        let baseline = self
            .order
            .get(selected.clone())
            .context("invalid task selection")?;
        let original = baseline.iter().copied().collect::<HashSet<_>>();
        if lines(call.site)
            .chain(lines(call.callee))
            .all(|point| original.contains(&point))
        {
            return Ok(selected);
        }
        // Preserve the lower-bound skip made for oversized leading lines.
        let skipped = self.order[..selected.start]
            .iter()
            .copied()
            .collect::<HashSet<_>>();
        let ranked = self.plan.render(baseline)?;
        let mut points = Vec::new();
        let mut seen = HashSet::new();
        for span in [call.site, call.callee] {
            for point in lines(span) {
                if skipped.contains(&point) {
                    return Ok(selected);
                }
                if seen.insert(point) {
                    points.push(point);
                }
            }
        }
        let complete: Vec<_> = std::iter::once(call.caller)
            .chain(call.definitions.iter().copied())
            .filter(|&(_, first, last)| last - first < original.len())
            .filter(|&span| lines(span).all(|point| original.contains(&point)))
            .collect();
        let requested = points.len();
        let planned: HashSet<_> = self.order.iter().copied().collect();
        let total = self.order.len() + points.iter().filter(|p| !planned.contains(p)).count();
        let mut fits = |points: &[Coord]| fits(self.plan.render(points)?, total - points.len());

        let protected: HashSet<_> = complete.iter().copied().flat_map(lines).collect();
        points.extend(
            baseline
                .iter()
                .copied()
                .filter(|p| protected.contains(p) && !seen.contains(p)),
        );
        if fits(&points)? {
            seen.extend(&points[requested..]);
        } else {
            // A larger cap can expose unrelated complete functions. Let them
            // compete for the space left after the explicit call and callee.
            points.truncate(requested);
            if !fits(&points)? {
                return Ok(selected);
            }
            for span in complete {
                add_range(&mut points, &mut seen, span, &mut fits)?;
            }
        }

        for entry in ranked.entries {
            let file = self
                .plan
                .files
                .iter()
                .position(|f| f.path == entry.path)
                .context("rendered source is absent from plan")?;
            for range in entry.ranges {
                add_range(
                    &mut points,
                    &mut seen,
                    (file, range.start, range.end),
                    &mut fits,
                )?;
            }
        }

        let mut order = self.order[..selected.start].to_vec();
        order.extend(points);
        let end = order.len();
        order.extend(
            self.order[selected.start..]
                .iter()
                .filter(|p| !seen.contains(p)),
        );
        debug_assert_eq!(total, order.len());
        self.order = order;
        // Finalization consumes the returned range and never packs again.
        self.boundaries = vec![end];
        Ok(selected.start..end)
    }
}
