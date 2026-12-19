//! Separate the described starting point from the requested implementation.
//! A test is a seed only when the question asks what it exercises.
use super::*;

#[derive(Default)]
pub(super) struct Goal<'a> {
    pub anchor: Option<&'a str>,
    pub action: Option<&'a str>,
    pub backend: bool,
}

impl<'a> Goal<'a> {
    pub fn parse(task: &'a str, intent: Intent) -> Self {
        let lower = task.to_ascii_lowercase();
        let has = |words: &[&str]| words.iter().any(|w| lower.contains(w));
        if intent == Intent::Tests {
            if has(&[
                "哪个测试",
                "哪些测试",
                "什么测试",
                "哪条测试",
                "which test",
                "what test",
            ]) {
                return Self::default();
            }
            for word in ["测试", "用例", " test "] {
                if let Some((left, right)) = lower.split_once(word)
                    && !left.trim().is_empty()
                    && [
                        "调用哪",
                        "哪个方法",
                        "哪个函数",
                        "交给哪",
                        "依靠哪",
                        "在哪里",
                        "calls which",
                        "invokes which",
                        "which method",
                        "which function",
                        "where does",
                    ]
                    .iter()
                    .any(|s| right.contains(s))
                {
                    let (anchor, rest) = task.split_at(left.len() + word.len());
                    let action = [
                        "哪个方法",
                        "哪个函数",
                        "在哪里",
                        "which method",
                        "which function",
                    ]
                    .iter()
                    .filter_map(|s| right.find(s).map(|i| &rest[i + s.len()..]))
                    .find(|tail| tail.chars().count() >= 5)
                    .unwrap_or(rest);
                    return Self {
                        anchor: Some(anchor),
                        action: Some(action),
                        backend: false,
                    };
                }
            }
            return Self::default();
        }
        if matches!(intent, Intent::Callers | Intent::Impact) {
            return Self::default();
        }
        let server = has(&[
            "后端",
            "服务端",
            "服务器端",
            "backend",
            "server-side",
            "on the server",
        ]);
        if has(&["谁发起", "哪个前端", "which client", "which frontend"])
            || !server
                && has(&[
                    "桌面",
                    "desktop",
                    "浏览器",
                    "browser",
                    "前端",
                    "渲染",
                    "客户端",
                    "界面上",
                    "frontend",
                    "front-end",
                    "client-side",
                    "render",
                    "发起请求",
                ])
        {
            return Self::default();
        }
        let action = ["在哪里", "在哪", "哪里", "where does ", "where is "]
            .iter()
            .filter_map(|s| lower.find(s).map(|i| (i, s.len())))
            .filter(|(i, _)| *i > 0)
            .min_by_key(|(i, len)| (*i, std::cmp::Reverse(*len)))
            .map(|(i, len)| &task[i + len..])
            .filter(|s| s.chars().count() >= 5);
        Self {
            anchor: None,
            action,
            backend: server,
        }
    }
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
            .filter_map(|(&id, c)| Some((id, c.anchor?)))
            .collect::<Vec<_>>();
        seeds.sort_by(|a, b| b.1.total_cmp(&a.1).then(a.0.cmp(&b.0)));
        let mut lookup = self.db.prepare(
            "SELECT f.path,s.qualified,f.digest,s.is_test FROM code_symbol s
             JOIN code_file f ON s.file=f.id WHERE f.project=? AND s.id=?",
        )?;
        for (seed, strength) in seeds.into_iter().take(24) {
            if strength < 0.45 {
                break;
            }
            let (path, name, hash, test): (String, String, String, bool) = lookup
                .query_row(params![self.project, seed], |r| {
                    Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?))
                })?;
            if !test || !verify(verified, Path::new(self.project), &path, hash)? {
                continue;
            }
            let links = self.neighbors(seed, verified, scores, Intent::Implementation)?;
            let mut choices = links
                .into_iter()
                .filter_map(|link| {
                    if link.incoming || link.test || link.loc.confidence? < 0.6 {
                        return None;
                    }
                    let c = scores.get(&link.id)?;
                    let action = c.action?;
                    if action < 0.35 {
                        return None;
                    }
                    let typed = matches!(
                        link.loc.resolution.as_deref(),
                        Some("local_type" | "parameter_type" | "constructor" | "field_type")
                    );
                    Some((action + if typed { 0.04 } else { 0. }, link))
                })
                .collect::<Vec<_>>();
            choices.sort_by(|a, b| b.0.total_cmp(&a.0).then(a.1.id.cmp(&b.1.id)));
            let Some((_, link)) = choices.into_iter().next() else {
                return Ok(None);
            };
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

pub(super) fn quoted_call(task: &str) -> bool {
    task.trim_start().lines().next().is_some_and(|line| {
        line.split('`')
            .skip(1)
            .step_by(2)
            .any(|code| code.contains('('))
    })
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
        if files.len() == 5 {
            break;
        }
    }
    let Some((sim, id, true)) = files
        .iter()
        .filter_map(|f| evidence[f].best)
        .max_by(|a, b| a.0.total_cmp(&b.0))
    else {
        return;
    };
    let winner = scores[&id].file.unwrap();
    if files[0] == winner || sim < 0.5 {
        return;
    }
    let Some(next) = files
        .iter()
        .filter(|&&f| f != winner)
        .filter_map(|f| evidence[f].best.map(|x| x.0))
        .max_by(f32::total_cmp)
    else {
        return;
    };
    let lexical = |f| evidence[&f].lexical.unwrap_or(usize::MAX);
    // Require agreement between independent channels for close calls.
    if sim - next >= 0.10 || (sim - next >= 0.015 && lexical(winner) < lexical(files[0])) {
        promote(ranked, id);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn quoted_call_in_heading_keeps_the_existing_rank() {
        assert!(quoted_call("Fix `Cache.fetch(key)` on startup"));
        assert!(!quoted_call(
            "Index refresh fails\nReproduction: `refresh()`"
        ));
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
        let parse = |s| Goal::parse(s, Intent::detect(s));
        let q = parse("支付测试调用哪个方法保存账单记录？");
        assert_eq!(q.anchor, Some("支付测试"));
        assert_eq!(q.action, Some("保存账单记录？"));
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
        assert!(!parse("Who calls the backend?").backend);
        assert!(parse("浏览器在哪里渲染项目列表？").action.is_none());
        assert!(parse("From the browser, where does the backend store invoices?").backend);
        assert_eq!(
            parse("提交表单后，在哪里处理新请求？").action,
            Some("处理新请求？")
        );
    }
}
