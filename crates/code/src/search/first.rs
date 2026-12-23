//! Separate the described starting point from the requested implementation.
//! A test is a seed only when the question asks what it exercises.
use super::*;

#[derive(Default)]
pub(super) struct Goal<'a> {
    pub anchor: Option<&'a str>,
    pub action: Option<&'a str>,
}

impl<'a> Goal<'a> {
    pub fn parse(query: &Query<'a>) -> Self {
        let task = query.raw;
        let intent = query.intent;
        if intent.incoming() {
            return Self::default();
        }
        let Some((pivot, end)) = query.question else {
            return Self::default();
        };
        if task[..pivot].trim().is_empty() || intent.has(Intent::TESTS) {
            return Self::default();
        }
        let anchor = query.anchor_end.map(|stop| task[..stop].trim());
        let action = task[end..].trim_start();
        if !action.chars().any(char::is_alphanumeric) {
            return Self::default();
        }
        Self {
            anchor,
            action: Some(action),
        }
    }
}

// Otsu (1979): maximize between-class variance over the distinct
// observed scores. Small shortlists need no bins or calibrated cosine floor.
// Positive singletons can corroborate a verified edge. Flat multi-candidate
// distributions provide no preference.
pub(crate) struct UpperClass(f32);

impl UpperClass {
    pub(crate) fn contains(&self, s: Option<f32>) -> bool {
        s.is_some_and(|v| v.is_finite() && v > 0. && v >= self.0)
    }
}

pub(crate) fn upper_class(scores: impl Iterator<Item = f32>) -> UpperClass {
    let mut values: Vec<_> = scores.filter(|s| s.is_finite()).collect();
    values.sort_by(f32::total_cmp);
    let total: f64 = values.iter().copied().map(f64::from).sum();
    let mut sum = 0.;
    let mut best = 0.;
    let mut floor = if values.len() == 1 {
        values[0]
    } else {
        f32::INFINITY
    };
    for (i, pair) in values.windows(2).enumerate() {
        sum += f64::from(pair[0]);
        if pair[0] == pair[1] {
            continue;
        }
        let left = (i + 1) as f64;
        let right = values.len() as f64 - left;
        let variance = left * right * (sum / left - (total - sum) / right).powi(2);
        if variance >= best {
            best = variance;
            floor = pair[1];
        }
    }
    UpperClass(floor)
}

pub(super) fn resolved(label: &str) -> bool {
    crate::relation_provenance(Some(label), None) != crate::Provenance::Ambiguous
}

impl CodeIndex<'_> {
    // The test and its callee must both pass the same freshness checks as
    // normal one-hop expansion. Compare the action only among its callees.
    pub(super) fn test_callee(
        &self,
        scores: &mut Scores,
        verified: &mut Verified,
    ) -> Result<Option<(i64, i64)>> {
        let mut seeds = scores
            .iter()
            .filter_map(|(&id, c)| Some((id, c.anchor.filter(|v| v.is_finite())?)))
            .collect::<Vec<_>>();
        seeds.sort_by(|a, b| b.1.total_cmp(&a.1).then(a.0.cmp(&b.0)));
        seeds.truncate(24);
        let mut eligible = Vec::new();
        let mut lookup = self.db.prepare(
            "SELECT f.path,s.qualified,f.digest,s.is_test FROM code_symbol s
             JOIN code_file f ON s.file=f.id WHERE f.project=? AND s.id=?",
        )?;
        for (seed, strength) in seeds {
            let (path, name, hash, test): (String, String, String, bool) = lookup
                .query_row(params![self.project, seed], |r| {
                    Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?))
                })?;
            if !test || !verify(verified, Path::new(self.project), &path, hash)? {
                continue;
            }
            eligible.push((seed, strength, path, name));
        }
        let strong_anchor = upper_class(eligible.iter().map(|s| s.1));
        for (seed, strength, path, name) in eligible {
            if !strong_anchor.contains(Some(strength)) {
                break;
            }
            let links = self.neighbors(seed, verified, scores, Intent::IMPLEMENTATION)?;
            let mut choices: Vec<_> = links
                .into_iter()
                .filter_map(|link| {
                    if link.incoming || link.test || !resolved(link.loc.resolution.as_deref()?) {
                        return None;
                    }
                    // Resolution establishes eligibility. Its confidence estimates
                    // binding certainty, not similarity to the requested action.
                    let evidence = scores.get(&link.id)?.action?;
                    (evidence.is_finite() && evidence > 0.).then_some((evidence, link))
                })
                .collect();
            // A resolved receiver can distinguish actions in the same
            // high-scoring group. Never lift one out of the lower group.
            // One eligible edge has no local contrast. Require independent
            // retrieval support or separation from the full action pool.
            if let [(score, link)] = choices.as_slice() {
                let c = &scores[&link.id];
                if !c.exact && !c.named && c.lexical.is_none() && c.passage.is_none() {
                    let mut pool = scores
                        .values()
                        .filter_map(|c| c.action)
                        .filter(|v| v.is_finite());
                    if pool.clone().nth(1).is_none()
                        || !upper_class(pool.by_ref()).contains(Some(*score))
                    {
                        continue;
                    }
                }
            }
            let high = upper_class(choices.iter().map(|c| c.0));
            choices.retain(|c| high.contains(Some(c.0)));
            choices.sort_by(|a, b| {
                expand::typed_receiver(&b.1.loc)
                    .cmp(&expand::typed_receiver(&a.1.loc))
                    .then_with(|| b.0.total_cmp(&a.0))
            });
            // Endpoint ids carry no information about an ambiguous call.
            let mut choices = choices.into_iter();
            let Some((best, link)) = choices.next() else {
                return Ok(None);
            };
            if choices.next().is_some_and(|(next, _)| best == next) {
                return Ok(None);
            }
            scores.get_mut(&link.id).unwrap().via = Some(Expansion {
                path,
                name,
                call_line: link.loc.call_line.unwrap(),
                direction: "callee",
                resolution: link.loc.resolution.unwrap(),
                confidence: link.loc.confidence.unwrap(),
            });
            return Ok(Some((seed, link.id)));
        }
        Ok(None)
    }
}

pub(super) fn promote(ranked: &mut [(f32, i64)], id: i64) {
    if let Some(pos) = ranked.iter().position(|r| r.1 == id) {
        ranked[..=pos].rotate_right(1);
    }
}

// Compare files rather than adjacent symbols. A runner-up can contain the
// strongest implementation even if its class won the file's lexical vote.
#[derive(Default)]
pub(super) struct FileEvidence {
    best: Option<(f32, i64, bool)>,
    lexical: Option<usize>,
}

impl FileEvidence {
    pub(super) fn observe(&mut self, id: i64, c: &Candidate, function: bool) {
        if let Some(rank) = c.lexical {
            self.lexical = Some(self.lexical.unwrap_or(rank).min(rank));
        }
        if let Some(sim) = c.similarity
            && self.best.is_none_or(|(s, _, _)| sim > s)
        {
            self.best = Some((sim, id, function));
        }
    }
}

pub(super) fn prefer_function(
    ranked: &mut [(f32, i64)],
    scores: &Scores,
    evidence: &HashMap<i64, FileEvidence>,
) {
    let mut files = Vec::new();
    for &(_, id) in ranked.iter() {
        let Some(file) = scores[&id].file else {
            continue;
        };
        if files.contains(&file) {
            continue;
        }
        if !evidence.contains_key(&file) {
            break;
        }
        files.push(file);
    }
    let Some((sim, id, true)) = files
        .iter()
        .filter_map(|f| evidence[f].best)
        .max_by(|a, b| a.0.total_cmp(&b.0))
    else {
        return;
    };
    let winner = scores[&id].file.unwrap();
    if files[0] == winner || sim <= 0. || protected(&scores[&ranked[0].1]) {
        return;
    }
    // Measure separation on the already verified shortlist. With only two
    // scores there is no independent estimate of spread, so require a
    // second channel. Never promote tied or non-finite observations.
    let mut n = 0.;
    let mut mean = 0.;
    let mut m2 = 0.;
    let mut next = f32::NEG_INFINITY;
    for &file in &files {
        let Some((score, _, _)) = evidence[&file].best else {
            continue;
        };
        if !score.is_finite() {
            return;
        }
        if file != winner {
            next = next.max(score);
        }
        n += 1.;
        let delta = f64::from(score) - mean;
        mean += delta / n;
        m2 += delta * (f64::from(score) - mean);
    }
    if n < 2. || !separates(sim, next) {
        return;
    }
    let lexical = |f| evidence[&f].lexical.unwrap_or(usize::MAX);
    let corroborated = lexical(winner) < lexical(files[0]);
    let spread = (m2 / (n - 1.)).sqrt();
    let margin = f64::from(sim) - f64::from(next);
    if (corroborated && margin > spread / n.sqrt()) || (n > 2. && margin > spread) {
        promote(ranked, id);
    }
}

fn protected(c: &Candidate) -> bool {
    c.exact || c.named || c.boost > 0. || c.endpoint || c.link_score > 0. || c.route_score > 0.
}

// Unit-vector similarities are bounded by one. Treat differences at
// single-precision roundoff as ties, including around zero.
fn separates(a: f32, b: f32) -> bool {
    a.is_finite() && b.is_finite() && a - b > f32::EPSILON
}

// Compare only candidates with evidence from both channels. A candidate
// with a weaker lexical rank cannot veto a challenger just by having the
// highest similarity among all hits. Conflicting winners remain neutral.
fn agreement<T>(eligible: impl Iterator<Item = (T, usize, f32)> + Clone) -> Option<T> {
    let min_rank = eligible.clone().map(|(_, r, _)| r).min()?;
    let max_sim = eligible.clone().map(|(_, _, v)| v).fold(0., f32::max);
    let mut winners = eligible.filter(|&(_, r, v)| r == min_rank && !separates(max_sim, v));
    let (id, _, _) = winners.next()?;
    winners.next().is_none().then_some(id)
}

// Pareto dominance on the verified shortlist. Keep the existing winner
// unless one function beats it in both retrieval channels; among such
// challengers the lexical order decides (see tests). File and graph
// boosts are outside
// these two orders and cannot be overruled here.
pub(super) fn consensus(
    ranked: &mut [(f32, i64)],
    scores: &Scores,
    functions: &std::collections::HashSet<i64>,
) {
    let Some(&(_, head)) = ranked.first() else {
        return;
    };
    let top = &scores[&head];
    if protected(top) {
        return;
    }
    let Some(sim) = top.similarity.filter(|v| v.is_finite()) else {
        return;
    };
    let eligible = ranked[1..].iter().filter_map(|&(_, id)| {
        let c = &scores[&id];
        let rank = c.lexical?;
        let value = c.similarity?;
        (functions.contains(&id)
            && c.test == top.test
            && separates(value, sim.max(0.))
            && rank < top.lexical.unwrap_or(usize::MAX))
        .then_some((id, rank, value))
    });
    if let Some(id) = agreement(eligible) {
        promote(ranked, id);
    }
}

// A large enclosing function can match through several unrelated passages.
// Resolve its own nested declarations only when both retrieval channels
// prefer the more specific implementation. Preserve the caller on ties.
pub(super) fn prefer_nested(hits: &mut [Hit]) {
    let Some((head, rest)) = hits.split_first() else {
        return;
    };
    let parent = &head.location;
    let Some(score) = head.similarity else { return };
    if parent.kind != "function"
        || head.implementation_basis.is_some()
        || head.identifier.is_some()
        || !head.references.is_empty()
        || (parent.start == head.snippet_start && parent.end == head.snippet_end)
    {
        return;
    }
    let limit = head.lexical_rank.unwrap_or(usize::MAX);
    let eligible = rest.iter().enumerate().filter_map(|(i, hit)| {
        let loc = &hit.location;
        let rank = hit.lexical_rank?;
        let sim = hit.similarity?;
        (loc.kind == "function"
            && rank < limit
            && score.is_finite()
            && separates(sim, score.max(0.)))
        .then_some((i + 1, rank, sim))
    });
    // Compare against the whole page before considering a local refinement.
    // A stronger unrelated result precludes a nested promotion. No sibling
    // inherits the winner's evidence.
    let Some(winner) = agreement(eligible) else {
        return;
    };
    let loc = &hits[winner].location;
    if loc.path == parent.path
        && loc.start > parent.start
        && loc.end <= parent.end
        && loc
            .name
            .rsplit_once("::")
            .is_some_and(|(owner, _)| owner == parent.name)
    {
        hits[..=winner].rotate_right(1);
    }
}

impl super::Results {
    /// Only trust the leading implementation when both independent orders
    /// agree. Require a second semantic measurement and reject near ties.
    pub(crate) fn leading_definition(&self, q: &str) -> bool {
        let Some((head, peers)) = self.hits.split_first() else {
            return false;
        };
        if !self.semantic
            || self.offline
            || head.location.kind != "function"
            || head.lexical_rank != Some(1)
            || !super::Intent::detect(q).implementation_only_or_general()
        {
            return false;
        }
        let Some(best) = head.similarity else {
            return false;
        };
        let mut compared = false;
        for other in peers {
            if other.lexical_rank == Some(1) {
                return false;
            }
            if let Some(score) = other.similarity {
                compared = true;
                if !separates(best, score) {
                    return false;
                }
            }
        }
        compared && separates(best, 0.)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn nested_owner_needs_independent_lexical_and_semantic_support() {
        let mut outer = literal::line_hit("x.js", "viewer", 1, "function viewer() {".into());
        outer.location.kind = "function".into();
        outer.location.name = "viewer".into();
        outer.location.end = 100;
        outer.lexical_rank = Some(3);
        outer.similarity = Some(0.5);
        let mut inner = outer.clone();
        inner.location.name = "viewer::zoom".into();
        inner.location.start = 10;
        inner.location.end = 20;
        inner.similarity = Some(0.8);
        inner.lexical_rank = Some(1);
        let mut page = [outer.clone(), inner.clone()];
        prefer_nested(&mut page);
        assert_eq!(page[0].location.start, 10);
        let mut sibling = inner.clone();
        sibling.location.name = "viewer::pan".into();
        sibling.location.start = 30;
        sibling.location.end = 40;
        sibling.lexical_rank = Some(4);
        sibling.similarity = Some(0.9);
        let mut page = [outer.clone(), sibling.clone(), inner.clone()];
        prefer_nested(&mut page);
        assert_eq!(page.map(|h| h.location.start), [10, 1, 30]);
        sibling.lexical_rank = Some(2);
        sibling.similarity = Some(0.7);
        let mut page = [outer.clone(), sibling.clone(), inner.clone()];
        prefer_nested(&mut page);
        assert_eq!(page.map(|h| h.location.start), [10, 1, 30]);
        let mut external = inner.clone();
        external.location.path = "other.js".into();
        external.similarity = Some(0.95);
        let mut page = [outer.clone(), external, sibling];
        prefer_nested(&mut page);
        assert_eq!(page[0].location.start, 1);
        for i in 0..6 {
            let mut page = [outer.clone(), inner.clone()];
            match i {
                0 => page[1].similarity = Some(0.5 + f32::EPSILON),
                1 => page[1].location.path = "other.js".into(),
                2 => page[1].location.name = "viewers::zoom".into(),
                3 => page[1].location.end = 101,
                4 => page[0].implementation_basis = Some("dispatch"),
                _ => page[1].lexical_rank = Some(4),
            }
            prefer_nested(&mut page);
            assert_eq!(page[0].location.start, 1);
        }
    }

    #[test]
    fn explicit_parent_wins_over_a_stronger_nested_hit() -> Result<()> {
        let mut parent = literal::line_hit("x.js", "viewer::zoom", 1, "function zoom() {".into());
        parent.location.kind = "function".into();
        parent.location.end = 90;
        parent.lexical_rank = Some(2);
        parent.similarity = Some(0.5);
        let mut child = parent.clone();
        child.location.name = "viewer::zoom::inner".into();
        child.location.start = 20;
        child.location.end = 25;
        child.lexical_rank = Some(1);
        child.similarity = Some(0.8);
        let mut hits = vec![parent, child];
        prefer_nested(&mut hits);
        assert_eq!(hits[0].location.start, 20);
        Query::parse("Read `viewer::zoom`").resolve(&mut hits, Path::new("."), &HashMap::new())?;
        assert_eq!(hits[0].location.start, 1);
        Ok(())
    }

    #[test]
    fn budget_agreement_requires_competing_scores_and_implementation_intent() -> Result<()> {
        let dir = tempfile::tempdir()?;
        let mut page = literal::search(dir.path(), &["unused.rs".into()], "test", 4)?;
        page.semantic = true;
        page.offline = false;
        let hit = |rank, score| {
            let mut h = literal::line_hit("a.rs", "sample", rank, "fn sample() {}".into());
            h.location.kind = "function".into();
            h.lexical_rank = Some(rank);
            h.similarity = Some(score);
            h
        };
        page.hits = vec![hit(1, 0.75)];
        assert!(!page.leading_definition("Find the implementation"));
        page.hits.push(hit(2, 0.5));
        assert!(page.leading_definition("Find the implementation"));
        for task in [
            "Who calls it?",
            "Which tests cover it?",
            "查看调用方",
            "只看测试",
        ] {
            assert!(!page.leading_definition(task), "{task}");
        }
        for peer in [
            hit(1, 0.5),
            hit(2, 0.75 - f32::EPSILON),
            hit(2, 0.85),
            hit(2, f32::NAN),
        ] {
            page.hits[1] = peer;
            assert!(!page.leading_definition("Find the implementation"));
        }
        Ok(())
    }

    #[test]
    fn consensus_requires_a_unique_verified_winner_in_both_orders() {
        let winner = |mut head: Candidate, a, b, functions: &[i64]| {
            head.lexical = Some(4);
            head.similarity = Some(0.5);
            let hit = |(lexical, similarity)| Candidate {
                lexical: Some(lexical),
                similarity: Some(similarity),
                ..Default::default()
            };
            let scores = Scores::from([(1, head), (2, hit(a)), (3, hit(b))]);
            let mut ranked = [(3., 1), (2., 2), (1., 3)];
            consensus(&mut ranked, &scores, &functions.iter().copied().collect());
            ranked[0].1
        };
        let top = || Candidate::default();
        let strong = (1, 0.7);
        let other = (2, 0.6);
        for head in [
            Candidate {
                link_score: 1.,
                ..top()
            },
            Candidate {
                route_score: 1.,
                ..top()
            },
            Candidate { boost: 1., ..top() },
        ] {
            assert_eq!(winner(head, strong, other, &[2, 3]), 1);
        }
        assert_eq!(winner(top(), (2, 0.5 + f32::EPSILON), other, &[2]), 1);
        assert_eq!(winner(top(), (1, 0.7 + f32::EPSILON), strong, &[2, 3]), 1);
        assert_eq!(winner(top(), other, strong, &[2, 3]), 3);
        assert_eq!(winner(top(), strong, strong, &[2, 3]), 1);
        assert_eq!(winner(top(), (1, 0.6), (2, 0.7), &[2, 3]), 1);
        assert_eq!(winner(top(), (3, 0.5), (4, 0.8), &[2, 3]), 1);
        assert_eq!(winner(top(), (1, f32::NAN), other, &[2]), 1);
        assert_eq!(
            winner(
                Candidate {
                    exact: true,
                    ..top()
                },
                strong,
                other,
                &[2, 3]
            ),
            1
        );
    }

    #[test]
    fn separate_observed_groups_without_an_absolute_cosine_threshold() {
        for scale in [1., 0.1] {
            let high = upper_class([0.52, 0.08, 0.5, 0.09, 0.09].into_iter().map(|v| v * scale));
            assert!(high.contains(Some(0.5 * scale)));
            assert!(!high.contains(Some(0.09 * scale)));
            assert!(!high.contains(Some(f32::NAN)));
            assert!(!high.contains(None));
        }
        assert!(!upper_class([0.9, 0.9].into_iter()).contains(Some(0.9)));
        assert!(!upper_class([f32::NAN].into_iter()).contains(Some(0.9)));
        assert!(!upper_class([-0.1].into_iter()).contains(Some(-0.1)));
        assert!(upper_class([0.1].into_iter()).contains(Some(0.1)));
        assert!(!resolved("heuristic"));
        assert!(resolved("explicit_import"));
    }

    #[test]
    fn quoted_call_in_heading_keeps_the_existing_rank() {
        assert!(Query::parse("Fix `Cache.fetch(key)` on startup").quoted_call);
        assert!(Query::parse("Fix ``Cache.fetch(key)`` on startup").quoted_call);
        assert!(!Query::parse("> see `fetch()`").quoted_call);
        assert!(!Query::parse("Fix `fetch()").quoted_call);
        assert!(!Query::parse("Index refresh fails\nReproduction: `refresh()`").quoted_call);
    }

    #[test]
    fn compare_verified_files_and_require_a_clear_function_winner() {
        let mut scores = Scores::new();
        let mut evidence = HashMap::<i64, FileEvidence>::new();
        // A lexical match on the class corroborates the method in that file.
        for (id, file, sim, rank, function) in [
            (1, 1, 0.6, 3, true),
            (2, 2, 0.5, 1, false),
            (3, 2, 0.66, 20, true),
            (4, 3, 0.65, 2, true),
            (5, 4, 0.85, 1, false),
        ] {
            let c = scores.entry(id).or_default();
            c.file = Some(file);
            c.similarity = Some(sim);
            c.lexical = Some(rank);
            evidence.entry(file).or_default().observe(id, c, function);
        }
        let first = |ids: &[i64]| {
            let mut ranked = ids.iter().map(|&id| (1., id)).collect::<Vec<_>>();
            prefer_function(&mut ranked, &scores, &evidence);
            ranked[0].1
        };
        assert_eq!(first(&[1, 2, 3]), 3);
        assert_eq!(first(&[1, 2, 3, 4]), 1);
        assert_eq!(first(&[1, 2, 3, 5]), 1);
        // Rescaling the scores preserves the same evidence.
        for f in evidence.values_mut() {
            f.best.as_mut().unwrap().0 *= 0.25;
        }
        let mut ranked = [(1., 1), (1., 2), (1., 3)];
        prefer_function(&mut ranked, &scores, &evidence);
        assert_eq!(ranked[0].1, 3);
        scores.get_mut(&1).unwrap().exact = true;
        ranked = [(1., 1), (1., 2), (1., 3)];
        prefer_function(&mut ranked, &scores, &evidence);
        assert_eq!(ranked[0].1, 1);
    }

    // Exercise the graph decision without requiring a model service.
    #[test]
    fn action_must_reach_a_fresh_production_callee() -> Result<()> {
        let dir = tempfile::tempdir()?;
        let root = dir.path().canonicalize()?;
        let files = [
            ("suite.rs", "#[test] fn test_flow(){ helper(); }"),
            ("logic.rs", "fn save(){}"),
        ];
        for (path, src) in files {
            std::fs::write(root.join(path), src)?;
        }
        let db = rusqlite::Connection::open_in_memory()?;
        db.execute_batch(include_str!("../schema.sql"))?;
        for (i, (path, src)) in files.iter().enumerate() {
            db.execute(
                "INSERT INTO code_file(id,project,path,digest) VALUES(?,?,?,?)",
                params![i as i64 + 1, root.to_str().unwrap(), path, digest(src)],
            )?;
        }
        db.execute_batch("
            INSERT INTO code_symbol(id,file,name,qualified,kind,first_line,last_line,snippet,calls,is_test)
            VALUES (1,1,'test_flow','test_flow','function',1,1,'','[]',1),
                   (2,1,'other','other','function',1,1,'','[]',1),
                   (3,2,'save','save','function',1,1,'','[]',0),
                   (4,1,'helper','helper','function',1,1,'','[]',0);
            INSERT INTO code_call(caller,name,receiver,line,target,resolution,confidence)
            VALUES (1,'other','',1,2,'local_scope',0.95),
                   (1,'save','',1,3,'explicit_import',1.0),
                   (1,'helper','*',1,4,'heuristic',0.12);")?;
        let index = CodeIndex::new(&db, root.to_str().unwrap());
        let mut scores = Scores::new();
        scores.entry(1).or_default().anchor = Some(0.8);
        for (id, action) in [(2, 0.94), (3, 0.61), (4, 0.92)] {
            scores.entry(id).or_default().action = Some(action);
        }
        let allow = || Verified::new(files.iter().map(|(path, _)| (*path).to_owned()).collect());
        scores.get_mut(&3).unwrap().action = Some(1e-6);
        assert!(index.test_callee(&mut scores, &mut allow())?.is_none());
        scores.get_mut(&3).unwrap().action = Some(0.61);
        scores.get_mut(&3).unwrap().lexical = Some(1);
        // Production symbols cannot compete for the test anchor.
        scores.get_mut(&3).unwrap().anchor = Some(0.9);
        assert_eq!(index.test_callee(&mut scores, &mut allow())?, Some((1, 3)));
        assert_eq!(scores[&3].via.as_ref().unwrap().name, "test_flow");
        for (path, src) in files {
            std::fs::write(root.join(path), "// changed")?;
            let mut verified = allow();
            assert!(index.test_callee(&mut scores, &mut verified)?.is_none());
            assert_eq!(verified.checked.get(path), Some(&None));
            std::fs::write(root.join(path), src)?;
        }
        Ok(())
    }

    #[test]
    fn distinguish_anchor_and_destination() {
        fn parse(s: &str) -> Goal<'_> {
            Goal::parse(&Query::parse(s))
        }
        let q = parse("阅读 `where 测试` 后，在哪里执行 `save()`？");
        assert_eq!(q.anchor, None);
        assert_eq!(q.action, Some("执行 `save()`？"));
        let q = parse("After `test where`, where does `save()` write?");
        assert_eq!(q.anchor, None);
        assert_eq!(q.action, Some("`save()` write?"));
        let q = parse("支付测试调用哪个方法保存账单记录？");
        assert_eq!(q.anchor, Some("支付测试"));
        assert_eq!(q.action, Some("方法保存账单记录？"));
        assert!(
            parse("In the payment test which method saves the invoice?")
                .anchor
                .is_some()
        );
        assert!(
            parse("Which test calls the invoice backend?")
                .anchor
                .is_none()
        );
        assert!(parse("哪些测试调用哪个函数？").anchor.is_none());
        assert!(parse("somewhere inside the parser").action.is_none());
        assert!(parse("cache_where is lost").action.is_none());
        assert!(
            parse("Which test checks where it is stored?")
                .anchor
                .is_none()
        );
        let q = parse("Payment tests — which adapter writes the receipt?");
        assert_eq!(q.anchor, Some("Payment tests"));
        assert_eq!(q.action, Some("adapter writes the receipt?"));
        assert!(parse("Who calls the backend?").action.is_none());
        for prefix in ["浏览器", "服务器", "任意模块"] {
            assert_eq!(
                parse(&format!("{prefix}在哪里渲染项目列表？")).action,
                Some("渲染项目列表？")
            );
        }
        assert_eq!(
            parse("提交表单后，在哪里处理新请求？").action,
            Some("处理新请求？")
        );
    }
}
