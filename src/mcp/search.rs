//! A connection-local search index over enabled tool metadata. The router remains
//! the only source of schemas and the only path to execution.
use super::reads;
use rmcp::model::Tool;
use std::collections::{BTreeSet, HashMap, HashSet};

struct Posting {
    tool: usize,
    weight: f64,
    operation: bool,
}

// Discover shared vocabulary from the enabled catalog, including localized
// titles. A word unique to one tool is evidence for that tool, not its peers.
struct Namespace {
    prefix: String,
    parts: BTreeSet<String>,
    shared: BTreeSet<String>,
}

pub(super) struct Index {
    names: Vec<String>,
    paths: HashMap<String, reads::ReadPath>,
    postings: HashMap<String, Vec<Posting>>,
    reads: HashSet<String>,
    read_actions: HashSet<String>,
    writes: HashSet<String>,
    numeric: HashSet<String>,
    required: Vec<usize>,
    namespaces: Vec<Namespace>,
    hybrid: Option<super::hybrid::Hybrid>,
}

pub(super) const SHORTLIST: usize = 3;
pub(super) const PREFIX_PAGE: usize = 8;

pub(super) struct Matches<'a> {
    pub names: Vec<&'a str>,
    pub page_size: usize,
}

type Score = (u32, f64);

// A unique operation match or a clear BM25 lead is sufficient. Two
// near-tied actions and scoped requests with no lexical match need help.
fn confident(ranked: &[(&String, Score)]) -> bool {
    match ranked {
        [] => false,
        [(_, (hits, _))] => *hits > 0,
        [(_, (hits, best)), (_, (next_hits, second)), ..] => {
            hits > next_hits || (*hits > 0 && *best >= *second * 1.35)
        }
    }
}

// Use the same analyzer for catalog text and queries. No query expansions or
// tool-specific synonyms. Adjacent non-ASCII pairs work without a dictionary.
fn terms(text: &str) -> BTreeSet<String> {
    let mut result = BTreeSet::new();
    const STOP: &[&str] = &[
        "is", "it", "in", "of", "by", "to", "and", "or", "with", "from", "an", "on", "at", "for",
        "the", "this", "which", "what", "where", "how", "are", "my", "please", "only", "local",
    ];
    for run in text.split(|c: char| !c.is_ascii_alphanumeric()) {
        if run.len() < 2 || STOP.contains(&run) {
            continue;
        }
        let word = if let Some(root) = run.strip_suffix("ies").filter(|r| r.len() > 2) {
            format!("{root}y")
        } else if run.len() > 3 && !["ss", "us", "is"].iter().any(|s| run.ends_with(s)) {
            run.strip_suffix('s').unwrap_or(run).to_owned()
        } else {
            run.to_owned()
        };
        result.insert(word);
    }
    for run in text.split(|c: char| c.is_ascii() || !c.is_alphanumeric()) {
        for (a, b) in run.chars().zip(run.chars().skip(1)) {
            result.insert(format!("{a}{b}"));
        }
    }
    result
}

fn namespace(name: &str) -> Option<&str> {
    name.rsplit_once('.').map(|(ns, _)| ns)
}

fn literal(token: &str) -> Option<&str> {
    let name = token.trim_matches(|c: char| !c.is_ascii_alphanumeric() && c != '_');
    (name.contains('.')
        && name
            .bytes()
            .all(|c| c.is_ascii_alphanumeric() || matches!(c, b'.' | b'_' | b'-')))
    .then_some(name)
}

fn before_exclusions(clean: &str) -> &str {
    [" do not ", " don't ", "，不要", "，别", "，无需"]
        .iter()
        .filter_map(|sep| clean.split_once(sep).map(|(head, _)| head))
        .min_by_key(|head| head.len())
        .unwrap_or(clean)
}

fn split_steps(query: &str) -> Option<(&str, &str)> {
    [
        " then ",
        " now ",
        "然后",
        "接着",
        "随后",
        "之后再",
        "后再",
        "，再",
        ",再",
    ]
    .iter()
    .filter_map(|sep| {
        let (head, tail) = query.rsplit_once(sep)?;
        // 接着做 describes resuming the same task, not a new action.
        let (head, tail) = (head.trim(), tail.trim());
        (!head.is_empty() && !tail.is_empty() && (*sep != "接着" || !tail.starts_with('做')))
            .then_some((head, tail))
    })
    .min_by_key(|(_, tail)| tail.len())
}

// Preserve prose next to numeric arguments only for numeric schema fields.
// Opaque argument values must never supply query terms.
fn without_assignments(query: &str, numeric: &HashSet<String>) -> String {
    let mut parts = Vec::new();
    for token in query.split_whitespace() {
        let Some((left, right)) = token.split_once('=') else {
            parts.push(token);
            continue;
        };
        let prefix = left.trim_end_matches(|c: char| c.is_ascii_alphanumeric() || c == '_');
        if prefix.len() == left.len() {
            continue;
        }
        if !prefix.is_empty() && !prefix.is_ascii() {
            parts.push(prefix);
        }
        let key = &left[prefix.len()..];
        if !numeric.contains(key) {
            continue;
        }
        let suffix = right.trim_start_matches(|c: char| c.is_ascii_digit());
        if suffix.len() < right.len()
            && suffix.starts_with(|c: char| !c.is_ascii())
            && !suffix.contains('=')
        {
            parts.push(suffix);
        }
    }
    parts.join(" ")
}

impl Index {
    pub fn new(mut tools: Vec<Tool>) -> Self {
        tools.sort_by(|a, b| a.name.cmp(&b.name));
        let mut names = Vec::new();
        tools.retain(|t| t.name != "tool.search");
        let paths = reads::paths(&tools);
        let mut reads = HashSet::new();
        let mut writes = HashSet::new();
        let mut numeric = HashSet::new();
        let mut opaque = HashSet::new();
        let mut required = Vec::new();
        let mut namespaces =
            std::collections::BTreeMap::<String, (usize, HashMap<String, usize>)>::new();
        let mut docs = Vec::new();
        let mut frequency = HashMap::new();
        for tool in tools {
            required.push(
                tool.input_schema
                    .get("required")
                    .and_then(serde_json::Value::as_array)
                    .map_or(0, Vec::len),
            );
            let read = reads::is_read(&tool);
            let name = tool.name.into_owned();
            if read {
                reads.insert(name.clone());
            } else if tool.annotations.as_ref().and_then(|a| a.read_only_hint) == Some(false) {
                writes.insert(name.clone());
            }
            let (scope, action) = name.rsplit_once('.').unwrap_or(("", &name));
            if !scope.is_empty() {
                let (size, counts) = namespaces.entry(scope.to_owned()).or_default();
                *size += 1;
                if let Some(title) = &tool.title {
                    for term in terms(&title.to_ascii_lowercase()) {
                        *counts.entry(term).or_default() += 1;
                    }
                }
            }
            let mut counts = HashMap::new();
            let mut add = |text: &str, weight: f64, operation: bool| {
                for word in terms(&text.to_ascii_lowercase()) {
                    let entry = counts.entry(word).or_insert((0, 0.0_f64, false));
                    entry.0 += 1;
                    entry.1 = entry.1.max(weight);
                    entry.2 |= operation;
                }
            };
            add(scope, 3., false);
            // In a compound action the leading verb describes the operation.
            // Trailing identifiers remain searchable as objects.
            let (verb, object) = action.split_once('_').unwrap_or((action, ""));
            add(verb, 4., true);
            add(object, 3., false);
            if let Some(title) = &tool.title {
                add(title, 2.5, false);
                let first = title.split_whitespace().next().unwrap_or_default();
                if first.is_ascii() {
                    add(first, 3., true);
                } else {
                    add(&first.chars().take(2).collect::<String>(), 3., true);
                }
            }
            if let Some(description) = &tool.description {
                // Negative capability statements create false matches for
                // disabled tools. Keep affirmative descriptions.
                for sentence in description.split(". ") {
                    let text = sentence.to_ascii_lowercase();
                    if !text.contains(" not ")
                        && !text.contains(" never ")
                        && !text.starts_with("no ")
                    {
                        add(sentence, 1., false);
                    }
                }
                add(
                    description.split_whitespace().next().unwrap_or_default(),
                    1.5,
                    true,
                );
            }
            if let Some(props) = tool
                .input_schema
                .get("properties")
                .and_then(serde_json::Value::as_object)
            {
                for (key, schema) in props {
                    let number =
                        |ty: &serde_json::Value| matches!(ty.as_str(), Some("integer" | "number"));
                    let ty = &schema["type"];
                    if number(ty)
                        || ty.as_array().is_some_and(|types| {
                            types.iter().any(number)
                                && types.iter().all(|t| t == "null" || number(t))
                        })
                    {
                        numeric.insert(key.clone());
                    } else {
                        opaque.insert(key.clone());
                    }
                    if read {
                        add(key, 0.7, false);
                    }
                }
            }
            for word in counts.keys() {
                *frequency.entry(word.clone()).or_insert(0) += 1;
            }
            names.push(name);
            docs.push(counts);
        }
        // Precompute BM25 contributions once. No schemas or user queries are cached.
        let n = docs.len() as f64;
        let length =
            |d: &HashMap<String, (u32, f64, bool)>| d.values().map(|v| v.0).sum::<u32>() as f64;
        let avg = docs.iter().map(length).sum::<f64>() / n.max(1.);
        let mut postings = HashMap::<String, Vec<_>>::new();
        for (id, doc) in docs.into_iter().enumerate() {
            let norm = 1.2 * (0.25 + 0.75 * length(&doc) / avg.max(1.));
            for (word, (count, weight, operation)) in doc {
                let idf = ((n + 1.) / (frequency[&word] as f64 + 0.5)).ln();
                let tf = count as f64;
                let score = weight * idf * tf * 2.2 / (tf + norm);
                postings.entry(word).or_default().push(Posting {
                    tool: id,
                    weight: score,
                    operation,
                });
            }
        }

        // When schemas disagree, treat the full value as opaque.
        numeric.retain(|key| !opaque.contains(key));
        // Infer action words from the enabled declarations. A verb also
        // used by a mutation is ambiguous and cannot imply a read.
        let read_actions: HashSet<_> = postings
            .iter()
            .filter_map(|(word, entries)| {
                let mut operations = entries.iter().filter(|e| e.operation).peekable();
                (operations.peek().is_some() && operations.all(|e| reads.contains(&names[e.tool])))
                    .then(|| word.clone())
            })
            .collect();
        let namespaces = namespaces
            .into_iter()
            .map(|(ns, (size, counts))| Namespace {
                parts: terms(&ns.to_ascii_lowercase()),
                prefix: format!("{ns}."),
                shared: counts
                    .into_iter()
                    .filter_map(|(word, n)| {
                        (n > 1 && n * 2 > size && !read_actions.contains(&word)).then_some(word)
                    })
                    .collect(),
            })
            .collect();
        Self {
            paths,
            names,
            reads,
            read_actions,
            writes,
            numeric,
            required,
            namespaces,
            postings,
            hybrid: None,
        }
    }

    pub fn hybrid(tools: Vec<Tool>, port: u16, rrf: bool) -> Self {
        let hybrid = super::hybrid::Hybrid::new(port, &tools, rrf);
        Self {
            hybrid: Some(hybrid),
            ..Self::new(tools)
        }
    }

    pub fn preload(&self, query: &str) -> Vec<&str> {
        let mut names = self.resolve(query, true).names;
        names.truncate(SHORTLIST);
        names
    }

    // Guided profiles load dependencies before their consumers. Explicit
    // read sequences can fill all slots, but never add an earlier mutation.
    pub fn plan(&self, query: &str) -> Vec<&str> {
        let lower = query.to_ascii_lowercase();
        let task = before_exclusions(&lower);
        let clean = without_assignments(task, &self.numeric);
        if clean.ends_with('.') && !clean.contains(' ') {
            return self.preload(query);
        }
        let mut named = Vec::new();
        for key in clean.split_whitespace().filter_map(literal) {
            if let Some(name) = self.reads.get(key)
                && !named.contains(&name.as_str())
            {
                named.push(name.as_str());
            } else {
                return self.preload(query);
            }
        }
        if named.len() == SHORTLIST && split_steps(&clean).is_some() {
            return named;
        }
        let fallback = self.preload(query);
        if !named.is_empty() || !fallback.iter().all(|n| self.reads.contains(*n)) {
            return fallback;
        }
        let mut plan = Vec::new();
        for name in fallback {
            if let Some(path) = self.paths.get(name)
                && !path.available(task)
                && !plan.contains(&path.provider.as_str())
            {
                plan.push(path.provider.as_str());
            }
            if !plan.contains(&name) {
                plan.push(name);
            }
        }
        plan.truncate(SHORTLIST);
        plan
    }

    pub fn search(&self, query: &str) -> Matches<'_> {
        self.resolve(query, false)
    }

    fn resolve(&self, query: &str, preload: bool) -> Matches<'_> {
        let lower = query.to_ascii_lowercase();
        let query = lower.as_str();
        // Keep namespace browsing alphabetical and independent of ranking.
        if query.contains('.')
            && query
                .bytes()
                .all(|c| c.is_ascii_alphanumeric() || matches!(c, b'.' | b'_' | b'-'))
        {
            let exact = self
                .names
                .iter()
                .any(|name| name.eq_ignore_ascii_case(query));
            let names = self
                .names
                .iter()
                .map(String::as_str)
                .filter(|name| {
                    if exact {
                        name.eq_ignore_ascii_case(query)
                    } else {
                        name.to_ascii_lowercase().starts_with(query)
                    }
                })
                .collect();
            return Matches {
                names,
                page_size: PREFIX_PAGE,
            };
        }

        let clean = without_assignments(query, &self.numeric);
        let query = before_exclusions(&clean);
        let Some((head, step)) = split_steps(query) else {
            let mut matches = self.rank_step(query, None, true);
            if let Some(&target) = matches.names.first()
                && let Some(path) = self.paths.get(target)
                && matches.names.len() <= SHORTLIST
                && !query
                    .split_whitespace()
                    .any(|word| literal(word) == Some(target))
                && !path.available(before_exclusions(&lower))
            {
                matches.names.retain(|name| *name != path.provider);
                matches.names.insert(1, path.provider.as_str());
            }
            return matches;
        };
        let previous = split_steps(head).map_or(head, |(_, last)| last);
        let prior = self.rank_step(previous, None, false).names.first().copied();
        let mut matches = self.rank_step(step, prior, true);
        if preload
            && let Some(prior) = prior
            && self.reads.contains(prior)
            && matches
                .names
                .first()
                .is_some_and(|n| self.reads.contains(*n) && *n != prior)
        {
            matches.names.retain(|n| *n != prior);
            matches.names.insert(1, prior);
        }
        matches
    }

    fn scopes(&self, query: &BTreeSet<String>) -> Vec<&Namespace> {
        let mut best = 0;
        let mut scopes = Vec::new();
        for ns in &self.namespaces {
            let matched = if ns.parts.is_subset(query) {
                ns.parts.len()
            } else {
                0
            };
            let strength = matched + ns.shared.intersection(query).count();
            if strength > best {
                scopes.clear();
                best = strength;
            }
            if strength == best && strength > 0 {
                scopes.push(ns);
            }
        }
        scopes
    }

    fn rank_step(&self, step: &str, prior: Option<&str>, allow_hybrid: bool) -> Matches<'_> {
        let empty = || Matches {
            names: vec![],
            page_size: SHORTLIST,
        };
        if let Some(name) = step.split_whitespace().find_map(literal) {
            return Matches {
                names: self
                    .names
                    .iter()
                    .find(|n| n.eq_ignore_ascii_case(name))
                    .map(String::as_str)
                    .into_iter()
                    .collect(),
                page_size: SHORTLIST,
            };
        }
        let text = step
            .split_whitespace()
            .filter(|word| !word.contains('_'))
            .collect::<Vec<_>>()
            .join(" ");
        let terms = terms(&text);
        let scopes = self.scopes(&terms);
        let explicit = match scopes.as_slice() {
            [only] => Some(only.prefix.as_str()),
            _ => None,
        };
        let browse = !terms.is_empty()
            && terms.iter().all(|t| {
                scopes
                    .iter()
                    .any(|ns| ns.parts.contains(t) || ns.shared.contains(t))
            });
        let read_verb = |term: &str| self.read_actions.contains(term);
        let first = step.split_whitespace().next().unwrap_or_default();
        let leading = if first.is_ascii() {
            first.to_owned()
        } else {
            first.chars().take(2).collect()
        };
        let read_only = read_verb(&leading) || step.ends_with(['?', '？']);
        let specific = terms
            .iter()
            .any(|w| !read_verb(w) && self.postings.contains_key(w));
        if !specific && !terms.iter().any(|t| read_verb(t)) {
            return empty();
        }
        let mut evidence = vec![0usize; self.names.len()];
        let mut leading_match = vec![false; self.names.len()];
        let mut scores = vec![(0u32, 0.); self.names.len()];
        for term in &terms {
            if let Some(entries) = self.postings.get(term) {
                for entry in entries {
                    let (hits, score) = &mut scores[entry.tool];
                    if !read_verb(term) || !specific {
                        evidence[entry.tool] += 1;
                    }
                    if entry.operation
                        && (explicit.is_some()
                            || term == &leading
                            || !read_verb(term)
                            || !term.is_ascii())
                    {
                        *hits += 1;
                    }
                    *score += entry.weight;
                    if entry.operation && *term == leading {
                        leading_match[entry.tool] = true;
                        *score += entry.weight;
                    }
                }
            }
        }
        let inherited = prior.and_then(namespace).map(|ns| format!("{ns}."));
        let scope = explicit.filter(|_| !browse).or_else(|| {
            inherited.as_deref().filter(|prefix| {
                scopes.is_empty()
                    && self.names.iter().enumerate().any(|(i, n)| {
                        n.starts_with(prefix)
                            && (evidence[i] > 0 || (scores[i].0 > 0 && terms.len() == 1))
                    })
            })
        });
        // An imperative write needs both the requested action and an object.
        // Do not fall back to reads of that object when the action is absent.
        let command = !read_only
            && !browse
            && self
                .names
                .iter()
                .enumerate()
                .any(|(i, n)| leading_match[i] && self.writes.contains(n));
        let mut ranked = Vec::new();
        for (i, (name, (hits, score))) in self.names.iter().zip(scores).enumerate() {
            if score == 0. || scope.is_some_and(|ns| !name.starts_with(ns)) {
                continue;
            }
            let write = self.writes.contains(name);
            if command {
                if !write || !leading_match[i] || (terms.len() > 1 && evidence[i] < 2) {
                    continue;
                }
            } else if write && !browse && (hits == 0 || read_only) {
                continue;
            }
            if browse {
                if !self.namespaces.iter().any(|s| {
                    name.starts_with(&s.prefix)
                        && terms
                            .iter()
                            .all(|w| s.parts.contains(w) || s.shared.contains(w))
                }) {
                    continue;
                }
                ranked.push((name, (0, 1.)));
                continue;
            }
            if evidence[i] == 0 && specific && scope.is_none() {
                continue;
            }
            // Suppress incidental mentions when there is no evidence for
            // the requested operation and only one word matched.
            if hits == 0 && !read_only && terms.len() > 1 && evidence[i] < 2 {
                continue;
            }
            // Broad collection requests cannot supply a required identifier.
            let penalty = if read_only && hits == 0 && evidence[i] <= 1 {
                self.required[i] as f64
            } else {
                0.
            };
            let score = score * (1. + evidence[i] as f64) / (1. + penalty);
            ranked.push((name, (hits, score)));
        }
        if ranked.is_empty() && !read_only {
            return empty();
        }
        ranked.sort_by(|(a, (hits_a, score_a)), (b, (hits_b, score_b))| {
            score_b
                .total_cmp(score_a)
                .then(hits_b.cmp(hits_a))
                .then(a.cmp(b))
        });
        // Avoid filling the page with weak matches on a shared noun.
        if let Some(&(_, (hits, best))) = ranked.first() {
            ranked.retain(|(_, (count, score))| (hits == 0 || *count > 0) && *score >= best * 0.4);
        }
        if browse {
            ranked.sort_by_key(|(n, _)| !self.reads.contains(n.as_str()));
        }
        // For paginated results only reorder the first page. A timeout on a
        // later page must never change membership across an offset.
        // Context extraction is lexical only. At most the final action may
        // need a semantic lookup, even for a multi-step request.
        if allow_hybrid
            && !browse
            && let Some(hybrid) = &self.hybrid
            && ranked
                .iter()
                .take(SHORTLIST)
                .all(|(n, _)| self.reads.contains(n.as_str()))
            && !confident(&ranked)
            && (!ranked.is_empty()
                || scope.is_some_and(|s| self.names.iter().any(|n| n.starts_with(s))))
            && let Some(dense) = tokio::task::block_in_place(|| hybrid.scores(step))
        {
            let (hits, best) = ranked.first().map(|r| r.1).unwrap_or_default();
            // Without an operation match a confident in-scope vector can recover
            // a synonym missed by the sparse index. Never widen an unscoped query.
            let paged = ranked.len() > SHORTLIST;
            if !paged
                && hits == 0
                && let Some(scope) = scope
            {
                for name in &self.names {
                    if name.starts_with(scope)
                        && self.reads.contains(name.as_str())
                        && dense[name.as_str()] >= 0.55
                        && !ranked.iter().any(|(n, _)| *n == name)
                    {
                        ranked.push((name, (0, 0.)));
                    }
                }
            }
            let end = if paged { SHORTLIST } else { ranked.len() };
            if hybrid.rrf {
                // Keep operation hits primary. Missing sparse hits contribute
                // nothing. Equal cosine scores share a rank.
                let mut similarities: Vec<_> = ranked[..end]
                    .iter()
                    .map(|(name, _)| dense[name.as_str()])
                    .collect();
                similarities.sort_by(|a, b| b.total_cmp(a));
                for (i, (name, (_, score))) in ranked[..end].iter_mut().enumerate() {
                    let d = similarities.partition_point(|s| *s > dense[name.as_str()]);
                    let reciprocal = |rank: usize| 1. / (60. + (rank + 1) as f64);
                    *score = reciprocal(d) + if *score > 0. { reciprocal(i) } else { 0. };
                }
            } else {
                for (name, (_, score)) in &mut ranked[..end] {
                    let lexical = *score / best.max(f64::EPSILON);
                    let cosine = dense[name.as_str()].max(0.);
                    *score = 0.45 * lexical + 0.55 * cosine;
                }
            }
            ranked[..end].sort_by(|(_, (ha, a)), (_, (hb, b))| hb.cmp(ha).then(b.total_cmp(a)));
            if !paged {
                ranked.truncate(SHORTLIST);
            }
        }
        Matches {
            names: ranked.into_iter().map(|(name, _)| name.as_str()).collect(),
            page_size: SHORTLIST,
        }
    }
}

#[cfg(test)]
mod tests;
