//! Deferred, case-sensitive name resolution. A citation never becomes a
//! call, and an uncertain match never picks the first definition.
use super::markdown::{Form, Mention, slug};
use super::{Diagnostic, Entity, Evidence, Graph, Hyperedge, Id};
use memora_code::Provenance;
use percent_encoding::percent_decode_str;
use std::collections::{BTreeMap, BTreeSet, HashMap, HashSet};
use std::path::Path;

#[derive(Default)]
pub(super) struct Registry {
    names: HashMap<String, Vec<Id>>,
    files: HashMap<String, Id>,
    basenames: HashMap<String, Vec<Id>>,
    by_file: HashMap<String, Vec<Id>>,
    headings: HashMap<String, Vec<Id>>,
    terms: HashMap<String, Id>,
}

enum Match {
    Hit(Id, &'static str, f64),
    Unresolved(Vec<Id>),
    // Require separate, unambiguous evidence in this section or an ancestor.
    NeedsContext(Id),
    Term,
    Ignore,
}

fn relative(doc: &str, cited: &str) -> Option<String> {
    if cited.starts_with('/') || cited.contains([':', '\\', '\0']) {
        return None;
    }
    let mut parts = doc.split('/').collect::<Vec<_>>();
    parts.pop();
    for s in cited.split('/') {
        match s {
            "" | "." => (),
            ".." => {
                parts.pop()?;
            }
            _ => parts.push(s),
        }
    }
    Some(parts.join("/"))
}

fn chain(name: &str) -> Option<Vec<&str>> {
    let parts: Vec<_> = name.split("::").flat_map(|s| s.split('.')).collect();
    parts
        .iter()
        .all(|s| {
            !s.is_empty()
                && !s.starts_with(|c: char| c.is_ascii_digit())
                && s.chars()
                    .all(|c| c.is_alphanumeric() || matches!(c, '_' | '$' | '!' | '?'))
        })
        .then_some(parts)
}

fn qualified(node: &Entity, parts: &[&str]) -> bool {
    if parts.len() <= 1 {
        return true;
    }
    let mut scope: Vec<_> = node.source_file.split('/').collect();
    if let Some(file) = scope.pop() {
        scope.push(file.rsplit_once('.').map_or(file, |p| p.0));
    }
    let owner: Vec<_> = node.label.split("::").flat_map(|p| p.split('.')).collect();
    // A module named after its class may appear twice in a qualified path.
    if scope.last() == owner.first() {
        scope.pop();
    }
    scope.extend(owner);
    scope.ends_with(parts)
}

fn match_one(ids: Vec<Id>, resolution: &'static str, confidence: f64) -> Match {
    if let [id] = ids.as_slice() {
        Match::Hit(*id, resolution, confidence)
    } else {
        Match::Unresolved(ids)
    }
}

fn plain(name: &str) -> bool {
    !name.contains('_')
        && !name
            .as_bytes()
            .windows(2)
            .any(|pair| pair[0].is_ascii_lowercase() && pair[1].is_ascii_uppercase())
}

impl Registry {
    pub(super) fn new(graph: &Graph) -> Self {
        let mut result = Self::default();
        for (id, node) in graph.nodes.iter().enumerate() {
            match node.kind.as_str() {
                "code_symbol" => {
                    let name = node
                        .aliases
                        .first()
                        .filter(|a| !a.starts_with("kn_") && !a.starts_with("table:"))
                        .unwrap_or(&node.label);
                    result.names.entry(name.clone()).or_default().push(id);
                    result
                        .by_file
                        .entry(node.source_file.clone())
                        .or_default()
                        .push(id);
                }
                "file" | "document" => {
                    let path = &node.source_file;
                    result.files.insert(path.clone(), id);
                    result
                        .basenames
                        .entry(path.rsplit('/').next().unwrap().into())
                        .or_default()
                        .push(id);
                }
                "concept" if node.id.starts_with("term:") => {
                    for alias in std::iter::once(&node.label).chain(&node.aliases) {
                        result.terms.insert(term_key(alias), id);
                    }
                }
                "section" | "workflow" | "decision" => {
                    result
                        .headings
                        .entry(node.label.clone())
                        .or_default()
                        .push(id);
                }
                _ => {}
            }
        }
        result
    }

    fn files(&self, graph: &Graph, doc: &str, path: &str, suffix: bool) -> Vec<Id> {
        let Some(joined) = relative(doc, path) else {
            return vec![];
        };
        if let Some(&id) = self.files.get(&joined) {
            return vec![id];
        }
        if !suffix
            || path.starts_with("./")
            || path.starts_with("../")
            || path.split('/').any(|s| s == "..")
        {
            return vec![];
        }
        if let Some(&id) = self.files.get(path) {
            return vec![id];
        }
        let base = path.rsplit('/').next().unwrap_or_default();
        self.basenames
            .get(base)
            .into_iter()
            .flatten()
            .copied()
            .filter(|&id| Path::new(&graph.nodes[id].source_file).ends_with(path))
            .collect()
    }

    fn link(&self, graph: &Graph, doc: &str, value: &str, wiki: bool) -> Match {
        let (target, fragment) = value.split_once('#').unwrap_or((value, ""));
        let target = target.split('?').next().unwrap_or_default();
        let (Ok(target), Ok(fragment)) = (
            percent_decode_str(target).decode_utf8(),
            percent_decode_str(fragment).decode_utf8(),
        ) else {
            return Match::Ignore;
        };
        if target.contains(':')
            || target.starts_with("//")
            || target.to_ascii_lowercase().ends_with(".pdf")
        {
            return Match::Ignore;
        }
        let mut files = if target.is_empty() {
            vec![self.files[doc]]
        } else {
            self.files(graph, doc, &target, wiki)
        };
        if files.is_empty() && wiki && !target.contains('.') {
            for ext in memora_code::MARKDOWN_EXTENSIONS {
                files.extend(self.files(graph, doc, &format!("{target}.{ext}"), true));
            }
            if files.is_empty() && fragment.is_empty() && !target.contains('/') {
                if let Some(ids) = self.headings.get(target.as_ref()) {
                    return match_one(ids.clone(), "wiki_heading", 0.95);
                }
                return Match::Term;
            }
        }
        let [file] = files.as_slice() else {
            return Match::Unresolved(files);
        };
        if fragment.is_empty() {
            return Match::Hit(*file, "file_link", 1.0);
        }
        let path = &graph.nodes[*file].source_file;
        if graph.nodes[*file].kind == "document" {
            for anchor in [fragment.to_string(), slug(&fragment)] {
                if let Some(&id) = graph.ids.get(&format!("section:{path}#{anchor}")) {
                    return Match::Hit(id, "heading_link", 1.0);
                }
            }
        }
        let (start, end) = fragment.split_once('-').unwrap_or((&fragment, &fragment));
        let lineno = |s: &str| s.strip_prefix('L')?.parse::<usize>().ok();
        if let (Some(lo), Some(hi)) = (lineno(start), lineno(end))
            && lo > 0
            && lo <= hi
        {
            if let Some(doc) = graph.documents.get(path) {
                let section = doc.owner(lo);
                if doc.sections[section].end >= hi {
                    return Match::Hit(graph.ids[&doc.key(path, section)], "line_link", 1.0);
                }
            }
            let mut matches = self
                .by_file
                .get(path)
                .into_iter()
                .flatten()
                .copied()
                .filter(|&id| {
                    graph.nodes[id].line <= lo && graph.nodes[id].end_line.is_some_and(|n| n >= hi)
                })
                .collect::<Vec<_>>();
            let size = |id: Id| {
                graph.nodes[id]
                    .end_line
                    .unwrap_or(0)
                    .saturating_sub(graph.nodes[id].line)
            };
            if let Some(min) = matches.iter().copied().map(size).min() {
                matches.retain(|&id| size(id) == min);
            }
            return match_one(matches, "line_link", 1.0);
        }
        Match::Unresolved(vec![])
    }

    // A reviewed semantic claim uses the same identity rules as a citation.
    // Never create a second concept for an unambiguous heading or symbol.
    pub(super) fn binding(
        &self,
        graph: &Graph,
        path: &str,
        line: usize,
        value: &str,
    ) -> Option<String> {
        let doc = graph.documents.get(path)?;
        let owner = doc.key(path, doc.owner(line));
        if graph.nodes[graph.ids[&owner]].label == value {
            return Some(owner);
        }
        let mut matches = self.headings.get(value).cloned().unwrap_or_default();
        let key = term_key(value);
        if let Some(&id) = self.terms.get(&key) {
            matches.push(id);
        }
        match self.code(graph, path, value) {
            Match::Hit(id, ..) | Match::NeedsContext(id) => matches.push(id),
            Match::Unresolved(ids) if !ids.is_empty() => return None,
            _ => {}
        }
        match matches.as_slice() {
            [id] => Some(graph.nodes[*id].id.clone()),
            [] if !key.is_empty() && !value.contains("::") && !value.ends_with("()") => {
                Some(format!("term:{key}"))
            }
            _ => None,
        }
    }

    fn code(&self, graph: &Graph, doc: &str, value: &str) -> Match {
        let called = value.ends_with("()");
        let value = value.strip_suffix("()").unwrap_or(value);
        let (path, symbol) = match value.split_once("::") {
            Some((left, right)) if left.contains(['/', '.']) => (Some(left), right),
            _ => (None, value),
        };
        if path.is_none() && !called && value.contains(['/', '.']) {
            if value.to_ascii_lowercase().ends_with(".pdf") || value.contains("://") {
                return Match::Ignore;
            }
            if let Some((file, range)) = value.rsplit_once(':')
                && !file.contains(':')
                && let (lo, hi) = range.split_once('-').unwrap_or((range, range))
                && lo.trim_start_matches('L').parse::<usize>().is_ok()
                && hi.trim_start_matches('L').parse::<usize>().is_ok()
            {
                let fragment = format!(
                    "L{}-L{}",
                    lo.trim_start_matches('L'),
                    hi.trim_start_matches('L')
                );
                return self.link(graph, doc, &format!("{file}#{fragment}"), true);
            }
            if value.contains('#') {
                return self.link(graph, doc, value, true);
            }
            let files = self.files(graph, doc, value, true);
            if !files.is_empty() {
                return match_one(files, "code_file", 1.0);
            }
            if value.contains('/') {
                return if value.contains(char::is_whitespace)
                    || value.starts_with('/')
                    || Path::new(value).extension().is_none()
                {
                    Match::Ignore
                } else {
                    Match::Unresolved(vec![])
                };
            }
        }
        let Some(parts) = chain(symbol) else {
            return Match::Ignore;
        };
        let name = parts.last().unwrap();
        let ids = self
            .names
            .get(*name)
            .into_iter()
            .flatten()
            .copied()
            .filter(|&id| qualified(&graph.nodes[id], &parts));
        if let Some(path) = path {
            let files = self.files(graph, doc, path, true);
            let [file] = files.as_slice() else {
                return Match::Unresolved(files);
            };
            let hits = ids
                .filter(|&id| graph.nodes[id].source_file == graph.nodes[*file].source_file)
                .collect();
            return match_one(hits, "path_qualified", 1.0);
        }
        if parts.len() == 1
            && matches!(
                *name,
                "print"
                    | "len"
                    | "str"
                    | "int"
                    | "bool"
                    | "float"
                    | "list"
                    | "dict"
                    | "map"
                    | "set"
                    | "range"
                    | "require"
                    | "parseInt"
                    | "eval"
                    | "type"
                    | "String"
                    | "Object"
                    | "Array"
                    | "Number"
                    | "Error"
                    | "Some"
                    | "None"
                    | "Ok"
                    | "Err"
            )
        {
            return Match::Ignore;
        }
        let candidates = ids
            .filter(|&id| {
                matches!(
                    graph.nodes[id].symbol_kind.as_deref(),
                    Some(
                        "function"
                            | "type"
                            | "method"
                            | "class"
                            | "trait"
                            | "interface"
                            | "struct"
                            | "enum"
                    )
                )
            })
            .collect::<Vec<_>>();
        if parts.len() == 1 && !called && plain(name) {
            if candidates.is_empty() {
                return Match::Ignore;
            }
            if let [id] = candidates.as_slice() {
                let node = &graph.nodes[*id];
                let file = &node.source_file;
                let exported = name.starts_with(char::is_uppercase)
                    && matches!(
                        file.rsplit('.').next(),
                        Some("go" | "cs" | "swift" | "scala")
                    );
                if matches!(node.symbol_kind.as_deref(), Some("function" | "method")) && !exported {
                    return Match::NeedsContext(*id);
                }
            }
        }
        match_one(
            candidates,
            if parts.len() > 1 {
                "qualified_mention"
            } else {
                "unique_mention"
            },
            0.95,
        )
    }
}

impl Graph {
    pub(super) fn resolve_mentions(&mut self) {
        let registry = Registry::new(self);
        let mut hits = vec![];
        let mut terms = BTreeMap::<String, Vec<(Id, usize, String)>>::new();
        let mut declarations = Vec::new();
        for (path, doc) in &self.documents {
            let mut cited = vec![HashSet::new(); doc.sections.len()];
            let resolved: Vec<_> = doc
                .mentions
                .iter()
                .map(|mention| {
                    let matched = match mention.form {
                        Form::Link | Form::Wiki => {
                            registry.link(self, path, &mention.value, mention.form == Form::Wiki)
                        }
                        Form::Code => registry.code(self, path, &mention.value),
                        Form::Term => Match::Term,
                    };
                    if let Match::Hit(id, ..) = matched {
                        cited[mention.owner].insert(id);
                    }
                    matched
                })
                .collect();
            // Keep only what is needed to remap explicit statements after
            // spelling variants have been merged across all documents.
            let mut endpoints = HashMap::new();
            for (index, (mention, matched)) in doc.mentions.iter().zip(resolved).enumerate() {
                let Mention {
                    value, line, owner, ..
                } = mention;
                let src = self.ids[&doc.key(path, *owner)];
                // Only a resolved mention licenses a bare lowercase word.
                // A sibling heading never lends evidence.
                let matched = if let Match::NeedsContext(target) = matched {
                    let symbol = &self.nodes[target];
                    let owner_name = symbol.label.rsplit_once("::").map(|(name, _)| name);
                    let mut scope = *owner;
                    loop {
                        if cited[scope].iter().any(|&i| {
                            let other = &self.nodes[i];
                            other.source_file == symbol.source_file
                                && owner_name.is_none_or(|name| other.label == name)
                        }) {
                            break Match::Hit(target, "contextual_mention", 0.95);
                        }
                        if scope == 0 {
                            break Match::Ignore;
                        }
                        scope = doc.sections[scope].parent;
                    }
                } else {
                    matched
                };
                if !doc.declarations.is_empty() {
                    match &matched {
                        Match::Hit(id, _, score) => {
                            endpoints.insert(index, (self.nodes[*id].id.clone(), *score));
                        }
                        Match::Term => {
                            endpoints.insert(index, (format!("term:{}", term_key(value)), 1.));
                        }
                        _ => {}
                    }
                }
                match matched {
                    Match::Hit(dst, resolution, score) if dst != src => {
                        let provenance = if score == 1.0 {
                            Provenance::Extracted
                        } else {
                            Provenance::Inferred
                        };
                        hits.push((
                            src,
                            dst,
                            Evidence::new("REFERENCES", path, *line, resolution)
                                .scored(provenance, score),
                        ));
                    }
                    Match::Term if value.chars().count() <= 100 => {
                        let key = term_key(value);
                        if !key.is_empty() {
                            terms
                                .entry(key)
                                .or_default()
                                .push((src, *line, value.clone()));
                        }
                    }
                    Match::Unresolved(ids) => {
                        let reason = if ids.is_empty() {
                            self.coverage.unresolved_mentions += 1;
                            "unresolved"
                        } else {
                            self.coverage.ambiguous_mentions += 1;
                            "ambiguous"
                        };
                        if self.coverage.diagnostics.len() < 64 {
                            self.coverage.diagnostics.push(Diagnostic {
                                source_file: path.clone(),
                                line: *line,
                                mention: value.clone(),
                                reason,
                                candidates: ids
                                    .iter()
                                    .take(8)
                                    .map(|&id| self.nodes[id].id.clone())
                                    .collect(),
                            });
                        }
                    }
                    _ => {}
                }
            }
            for d in &doc.declarations {
                if let (Some((left, a)), Some((right, b))) =
                    (endpoints.get(&d.left), endpoints.get(&(d.left + 1)))
                {
                    let site = Evidence::new(
                        &d.relation,
                        path,
                        doc.mentions[d.left].line,
                        "markdown_declaration",
                    );
                    declarations.push((left.clone(), right.clone(), site, a.min(*b)));
                }
            }
        }
        for (src, dst, evidence) in hits {
            self.connect(src, dst, evidence);
        }
        self.add_terms(terms);
        for (left, right, evidence, mut score) in declarations {
            let (Some(&src), Some(&dst)) = (self.ids.get(&left), self.ids.get(&right)) else {
                continue;
            };
            if src == dst {
                continue;
            }
            if self.nodes[src].id != left || self.nodes[dst].id != right {
                score = score.min(0.8);
            }
            let p = if score == 1.0 {
                Provenance::Extracted
            } else {
                Provenance::Inferred
            };
            self.connect(src, dst, evidence.scored(p, score));
        }
        self.group_workflows();
    }

    fn group_workflows(&mut self) {
        let mut groups = BTreeMap::<Id, BTreeSet<Id>>::new();
        let mut step_owner = HashMap::new();
        for edge in &self.edges {
            if edge.evidence.relation == "HAS_STEP" {
                groups.entry(edge.src).or_default().insert(edge.dst);
                step_owner.insert(edge.dst, edge.src);
            }
        }
        for edge in &self.edges {
            if !matches!(edge.evidence.relation.as_str(), "REFERENCES" | "MENTIONS") {
                continue;
            }
            let owner = step_owner.get(&edge.src).copied().unwrap_or(edge.src);
            if owner != edge.dst
                && (groups.contains_key(&owner) || self.nodes[owner].kind == "workflow")
            {
                groups.entry(owner).or_default().insert(edge.dst);
            }
        }
        for (owner, members) in groups {
            if members.len() < 2 {
                continue;
            }
            let section = &self.nodes[owner];
            self.hyperedges.push(Hyperedge {
                label: section.label.clone(),
                source_file: section.source_file.clone(),
                line: section.line,
                members: std::iter::once(owner)
                    .chain(members)
                    .map(|i| self.nodes[i].id.clone())
                    .collect(),
            });
        }
    }
}

pub(super) fn term_key(name: &str) -> String {
    name.to_lowercase()
        .split([' ', '\t', '-', '_'])
        .filter(|s| !s.is_empty())
        .collect::<Vec<_>>()
        .join(" ")
}

// Small, deterministic LSH bands over character trigrams keep spelling
// comparisons out of the quadratic path. Never compare code or headings.
fn bands(key: &str) -> Vec<[u32; 2]> {
    let chars: Vec<_> = key.chars().collect();
    if chars.len() < 16 || !key.contains(' ') {
        return vec![];
    }
    let mut signature = [u32::MAX; 16];
    for window in chars.windows(3) {
        let hash = blake3::hash(window.iter().collect::<String>().as_bytes());
        let a = u32::from_le_bytes(hash.as_bytes()[..4].try_into().unwrap());
        let b = u32::from_le_bytes(hash.as_bytes()[4..8].try_into().unwrap()) | 1;
        for (i, min) in signature.iter_mut().enumerate() {
            *min = (*min).min(a.wrapping_add((i as u32).wrapping_mul(b)));
        }
    }
    signature.as_chunks::<2>().0.to_vec()
}

fn transposition(left: &str, right: &str) -> bool {
    if left.len() != right.len() || strsim::jaro_winkler(left, right) < 0.97 {
        return false;
    }
    let mut diff = left
        .chars()
        .zip(right.chars())
        .enumerate()
        .filter(|(_, (a, b))| a != b);
    matches!((diff.next(),diff.next(),diff.next()), (Some((i,(a,b))),Some((j,(c,d))),None)
        if i+1 == j && a == d && b == c && a.is_alphabetic() && b.is_alphabetic())
}

impl Graph {
    fn add_terms(&mut self, terms: BTreeMap<String, Vec<(Id, usize, String)>>) {
        let mut index: HashMap<_, Vec<&str>> = HashMap::new();
        for key in terms.keys() {
            for (i, band) in bands(key).into_iter().enumerate() {
                index.entry((i, band)).or_default().push(key);
            }
        }
        let mut twins = BTreeMap::new();
        for key in terms.keys() {
            let candidates: BTreeSet<_> = bands(key)
                .into_iter()
                .enumerate()
                .filter_map(|band| index.get(&band))
                .filter(|bucket| bucket.len() <= 64)
                .flatten()
                .copied()
                .filter(|&other| other != key && transposition(other, key))
                .collect();
            if candidates.len() == 1 {
                twins.insert(key.as_str(), *candidates.first().unwrap());
            }
        }
        for (key, sites) in &terms {
            let canonical = match twins.get(key.as_str()) {
                Some(&twin)
                    if twins.get(twin) == Some(&key.as_str())
                        && (terms[twin].len() > sites.len()
                            || (terms[twin].len() == sites.len() && twin < key.as_str())) =>
                {
                    twin
                }
                _ => key.as_str(),
            };
            let (origin, line, label) = &terms[canonical][0];
            let term = self.insert(Entity::new(
                format!("term:{canonical}"),
                "concept",
                label,
                &self.nodes[*origin].source_file,
                *line,
            ));
            if canonical != key {
                self.ids.insert(format!("term:{key}"), term);
            }
            for (src, line, value) in sites {
                if !self.nodes[term].matches(value) {
                    self.nodes[term].aliases.push(value.clone());
                    self.coverage.merged_entities += 1;
                }
                let mut evidence = Evidence::new(
                    "MENTIONS",
                    &self.nodes[*src].source_file,
                    *line,
                    "declared_term",
                );
                if canonical != key {
                    evidence.resolution = "spelling_variant".into();
                    evidence = evidence.scored(Provenance::Inferred, 0.8);
                }
                self.connect(*src, term, evidence);
            }
        }
    }
}
