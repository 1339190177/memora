use super::*;

pub(super) struct Seed {
    pub file: usize,
    pub start: usize,
    pub end: usize,
    pub symbol: String,
    pub origin: Origin,
    pub score: f32,
    pub confidence: f32,
    pub role: Role,
}

fn identifiers(s: &str) -> impl Iterator<Item = &str> {
    s.split(|c: char| !c.is_alphanumeric() && c != '_')
        .filter(|w| w.len() >= 4)
}

impl Plan {
    pub(super) fn collect(
        &mut self,
        index: &CodeIndex<'_>,
        q: &str,
        allowed: &HashSet<String>,
        result: Option<&Results>,
        supplement: bool,
    ) -> Result<()> {
        let lower = q.to_ascii_lowercase();
        let tests = ["test", "assert", "测试", "断言"]
            .iter()
            .any(|w| lower.contains(w));
        let mut terms = supplement::words(&lower);
        let mut seeds = vec![];
        let mut pool = vec![];
        let mut named = allowed
            .iter()
            .filter(|p| {
                q.split(|c: char| c.is_whitespace() || "`'\"()[],，？?".contains(c))
                    .any(|s| s == p.as_str())
            })
            .collect::<Vec<_>>();
        named.sort();
        for path in named.into_iter().take(self.limit) {
            if let Some(i) = self.file(allowed, path, None)? {
                let lines = &self.files[i].lines;
                let n = lines
                    .iter()
                    .take(4096)
                    .enumerate()
                    .max_by_key(|(j, l)| {
                        (
                            identifiers(&l.to_ascii_lowercase())
                                .filter(|s| terms.contains(*s))
                                .count(),
                            std::cmp::Reverse(*j),
                        )
                    })
                    .map_or(1, |(j, _)| j + 1);
                seeds.push(Seed {
                    file: i,
                    start: n,
                    end: n + 60,
                    symbol: path.clone(),
                    origin: Origin::Explicit,
                    score: 200.,
                    confidence: 1.,
                    role: Role::Definition,
                });
            }
        }
        if let Some(r) = result {
            for (rank, h) in r.hits.iter().enumerate() {
                let loc = &h.location;
                let path = &loc.path;
                let hash = r.checked.get(path).and_then(|v| v.as_deref());
                if !r.literal_only && hash.is_none() {
                    continue;
                }
                let Some(file) = self.file(allowed, path, hash)? else {
                    continue;
                };
                let name = loc.name.rsplit("::").next().unwrap_or_default();
                if rank < 5 && name.len() >= 5 {
                    terms.insert(name.to_ascii_lowercase());
                }
                let companion = h.identifier.is_some() && rank >= 32;
                let score = if companion {
                    90.
                } else {
                    100. - (rank as f32).sqrt() * 11.
                };
                let role = if supplement::test_file(path) {
                    Role::Test
                } else {
                    Role::Definition
                };
                let origin = if companion {
                    Origin::Companion
                } else {
                    Origin::Search
                };
                let mut seed = Seed {
                    file,
                    start: loc.start,
                    end: loc.end,
                    symbol: name.into(),
                    origin,
                    score,
                    confidence: 1.,
                    role,
                };
                if loc.end.saturating_sub(loc.start) > 56 {
                    self.offer(&seed, loc.start, loc.start, score - 4.);
                    seed.start = h.snippet_start;
                    seed.end = h.snippet_end;
                }
                seeds.push(seed);
                pool.push(Candidate {
                    path: path.clone(),
                    start: h.snippet_start,
                    end: h.snippet_end,
                    via: "search".into(),
                    hash: hash.map(str::to_owned),
                });
            }
            if supplement && !r.literal_only {
                self.expand(index, allowed, &mut seeds)?;
            }
        }
        if supplement {
            supplement::extend(
                index,
                q,
                result,
                allowed,
                &mut pool,
                &mut Navigation::default(),
            )?;
            for c in pool.into_iter().filter(|c| c.via != "search").take(12) {
                if let Some(file) = self.file(allowed, &c.path, c.hash.as_deref())? {
                    let test = c.via == "test_source";
                    seeds.push(Seed {
                        file,
                        start: c.start,
                        end: c.end,
                        symbol: c.path,
                        score: if test { 85. } else { 56. },
                        confidence: 0.7,
                        role: if test { Role::Test } else { Role::Use },
                        origin: Origin::Supplement,
                    });
                }
            }
        }
        for seed in seeds {
            self.granular(&seed, &terms, tests);
        }
        Ok(())
    }

    fn offer(&mut self, seed: &Seed, start: usize, end: usize, score: f32) {
        let lines = &self.files[seed.file].lines;
        let end = end.min(lines.len());
        if start == 0 || start > end {
            return;
        }
        let body = &lines[start - 1..end];
        if body.iter().any(|l| l.len() > 2048) || body.iter().all(|l| l.trim().is_empty()) {
            return;
        }
        let cost = body.iter().map(|l| 1 + l.len() / 3).sum();
        self.items.push(Evidence {
            file: seed.file,
            start,
            end,
            symbol: seed.symbol.clone(),
            role: seed.role,
            origin: seed.origin,
            confidence: seed.confidence,
            score,
            cost,
        });
    }

    fn granular(&mut self, seed: &Seed, terms: &HashSet<String>, tests: bool) {
        let start = seed.start;
        let end = seed
            .end
            .min(self.files[seed.file].lines.len())
            .min(start + 127);
        if start == 0 || start > end {
            return;
        }
        let score = seed.score;
        let mut statements = vec![];
        for n in start..=end {
            let line = self.files[seed.file].lines[n - 1].trim();
            if line.is_empty() || line.starts_with("//") || line.starts_with('#') {
                continue;
            }
            let lower = line.to_ascii_lowercase();
            let matched = identifiers(&lower)
                .filter(|s| terms.contains(*s))
                .count()
                .min(4);
            let role = if supplement::assertion(line) {
                Role::Test
            } else if line.contains(".set(") || line.contains(" = ") {
                Role::Write
            } else if line.contains(".get(") || line.contains('[') {
                Role::Read
            } else if n == start {
                seed.role
            } else {
                Role::Use
            };
            let value = matched * 4
                + usize::from(line.contains("return ") || line.starts_with("if ")) * 2
                + usize::from(tests && role == Role::Test) * 9
                + usize::from(matches!(role, Role::Read | Role::Write)) * 2;
            if value > 0 {
                statements.push((value, n, role));
            }
        }
        statements.sort_by_key(|&(v, n, _)| (std::cmp::Reverse(v), n));
        if end - start <= 16 {
            self.offer(seed, start, end, score + 3.);
        } else {
            self.offer(seed, start, start + 1, score - 3.);
            self.offer(seed, start, end, score - 24.);
        }
        for (v, n, role) in statements.into_iter().take(4) {
            let statement = Seed {
                symbol: seed.symbol.clone(),
                role,
                ..*seed
            };
            self.offer(&statement, n, n, score + v as f32);
            self.offer(
                &statement,
                n.saturating_sub(2).max(start),
                (n + 3).min(end),
                score + v as f32 - 5.,
            );
        }
    }
}
