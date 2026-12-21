//! Keep the verified plan only for the lifetime of a task request. The owner
//! measures the final response including other sources before issuing handles.
use super::*;
use std::ops::Range;

struct Snapshot {
    tree: TrackedTree,
    allowed: HashSet<String>,
    checks: crate::FileChecks,
}

pub struct TaskPlan {
    snapshot: Option<Snapshot>,
    plan: Plan,
    order: Vec<(usize, usize)>,
    boundaries: Vec<usize>,
    pub files: Vec<String>,
    pub source_first: bool,
    pub symbols: Vec<String>,
}

pub fn token_count(text: &str) -> usize {
    BPE.as_ref()
        .map_or(text.len(), |enc| enc.encode_ordinary(text).len())
}

impl TaskPlan {
    /// Body text in a detailed issue may include unrelated history, quoted
    /// expectations or tracebacks. Infer the request from its heading.
    pub fn intent_text(query: &str) -> &str {
        if repair::report(query) {
            query.lines().next().unwrap_or(query)
        } else {
            query
        }
    }

    pub fn head(&self) -> Option<&str> {
        self.plan.head.as_deref()
    }

    pub fn lines(&self) -> usize {
        self.order.len()
    }

    /// Prefer a complete final block. A single oversized block still admits
    /// a partial excerpt so a tight budget never discards all the evidence.
    pub fn complete_end(&self, selection: Range<usize>) -> usize {
        let end = self.boundaries.partition_point(|&n| n <= selection.end);
        self.boundaries[..end]
            .last()
            .copied()
            .filter(|&n| n > selection.start && selection.end - n <= 12)
            .unwrap_or(selection.end)
    }

    pub fn page(&self, selection: Range<usize>) -> Result<Compact> {
        self.plan.render(
            self.order
                .get(selection)
                .context("invalid task selection")?,
        )
    }

    pub fn issue(self, session: &mut NavigationSession, selection: Range<usize>) -> Result<()> {
        let page = self.page(selection)?;
        ensure!(
            page.entries.iter().map(|f| f.ranges.len()).sum::<usize>() <= 256,
            "too many source intervals"
        );
        if let Some(snapshot) = self.snapshot {
            let (tree, allowed) = TrackedTree::task_tree(&self.plan.project)?;
            ensure!(
                tree == snapshot.tree && allowed == snapshot.allowed,
                "workspace changed during retrieval, retry"
            );
            verify_head(&self.plan.project, self.plan.head.as_deref())?;
            session.task_checks = snapshot.checks;
        } else {
            verify_head(&self.plan.project, self.plan.head.as_deref())?;
        }
        session.issue(&self.plan, &page);
        Ok(())
    }
}

impl FileRanges {
    pub fn category(&self) -> &'static str {
        super::super::category(&self.path)
    }
}

impl NavigationSession {
    /// Reuse index digests only inside this live session. Every task enumerates
    /// tracked and ignored paths again and re-reads all selected source bytes.
    /// A failed request drops its pending checks before returning.
    pub fn prepare_task(
        &mut self,
        index: CodeIndex<'_>,
        query: &str,
        semantic: bool,
        history_path: impl FnOnce(&mut [crate::Lineage]) -> Option<String>,
    ) -> Result<(TaskPlan, Vec<crate::Lineage>)> {
        let (tree, allowed) = TrackedTree::task_tree(index.project)?;
        let repo = crate::GitRepo::open(index.project)?;
        let head = repo.head()?;
        let mut checks = std::mem::take(&mut self.task_checks);
        index.refresh_inner(&tree, Some(&mut checks), |_, _| Ok(()), false, false)?;
        let mut history = match &head {
            Some(id) => index.visible_lineage(&repo, id, &allowed)?,
            None => Vec::new(),
        };
        let path = history_path(&mut history);
        let mut plan =
            self.plan_visible(index, query, semantic, path.as_deref(), head, &allowed)?;
        plan.snapshot = Some(Snapshot {
            tree,
            allowed,
            checks,
        });
        Ok((plan, history))
    }

    pub fn task_plan(
        &self,
        index: CodeIndex<'_>,
        query: &str,
        semantic: bool,
        history_path: Option<&str>,
    ) -> Result<TaskPlan> {
        let head = crate::GitRepo::open(index.project)?.head()?;
        let allowed = visible(index.project)?;
        self.plan_visible(index, query, semantic, history_path, head, &allowed)
    }

    fn plan_visible(
        &self,
        index: CodeIndex<'_>,
        query: &str,
        semantic: bool,
        history_path: Option<&str>,
        head: Option<String>,
        allowed: &HashSet<String>,
    ) -> Result<TaskPlan> {
        #[cfg(feature = "local-model")]
        let index = match &self.cache {
            Some(cache) if index.cache.is_none() => index.with_cache(cache),
            _ => index,
        };
        let mut index = index;
        let q = query.trim();
        ensure!(
            !q.is_empty() && q.len() <= 4096 && !memora_storage::sensitive(q),
            "invalid or sensitive query"
        );
        index.evidence_pool = true;
        // A detailed report already supplies identifiers and reproduction steps.
        // Use the compact source ranking unchanged. Preserve task expansion
        // for short questions, translated terms and history-directed lookups.
        let extra = rewrite::rewrite(q);
        let shared = repair::report(q)
            && history_path.is_none()
            && (extra.is_empty() || !q.chars().any(crate::search::han))
            && std::env::var("MEMORA_REPAIR_SLICES").as_deref() != Ok("0");
        let expanded = if shared || extra.is_empty() || q.len() + 1 + extra.len() > 4096 {
            q.to_owned()
        } else {
            format!("{q} {extra}")
        };
        let mut symbols = Vec::new();
        let result = if allowed.iter().any(|p| TrackedTree::supports(Path::new(p))) {
            let mut result = index.search(q, 32, semantic, &[])?;
            if expanded != q && !result.literal_only {
                // Keep mixed-language API names, but do not spend the
                // lexical term cap on untranslated Han bigrams a second time.
                let english = expanded
                    .split(|c: char| !c.is_ascii())
                    .map(str::trim)
                    .filter(|s| !s.is_empty())
                    .collect::<Vec<_>>()
                    .join(" ");
                result = index.expand_task(result, &english, 32)?;
            }
            result.prefer_source(q);
            for hit in result.hits.iter().take(12) {
                if !symbols.contains(&hit.location.name) {
                    symbols.push(hit.location.name.clone());
                }
            }
            Some(result)
        } else {
            None
        };
        let source_first = shared
            && result
                .as_ref()
                .is_some_and(|r| !r.literal_only && !r.hits.is_empty());
        let mut plan = Plan {
            head,
            id: String::new(),
            project: index.project.into(),
            files: vec![],
            items: vec![],
            limit: if source_first {
                NavigationOptions::default().limit
            } else {
                12
            },
            semantic: result.as_ref().is_some_and(|r| r.semantic),
            offline: result.as_ref().is_some_and(|r| r.offline),
        };
        let mut prompt = expanded;
        if let Some(path) =
            history_path.filter(|p| allowed.contains(*p) && !memora_storage::sensitive(p))
        {
            prompt.push(' ');
            prompt.push_str(path);
        }
        plan.collect(&index, &prompt, q, allowed, result.as_ref(), true)?;
        if !source_first {
            plan.focus(&prompt);
            plan.blocks(&prompt);
        }
        let mut boundaries = vec![];
        let order = plan.order_blocks(&mut boundaries);
        let mut files = Vec::new();
        for &(i, _) in &order {
            let path = &plan.files[i].path;
            if !files.contains(path) {
                files.push(path.clone());
            }
        }
        Ok(TaskPlan {
            snapshot: None,
            source_first,
            plan,
            order,
            boundaries,
            files,
            symbols,
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn history_path_does_not_name_a_repair_dependency() -> Result<()> {
        let tmp = tempfile::tempdir()?;
        let root = tmp.path().canonicalize()?;
        let policy = format!(
            "class QuotaPolicy:\n    def authorize_charge(self, order):\n{}        return order.balance > 0\n",
            "        audit(order)\n".repeat(32)
        );
        for (path, text) in [
            (
                "app.py",
                "from policy import QuotaPolicy\n\ndef submit_payment(order):\n    return QuotaPolicy().authorize_charge(order)\n",
            ),
            ("QuotaPolicy.md", "notes\n"),
            ("policy.py", policy.as_str()),
        ] {
            std::fs::write(root.join(path), text)?;
        }
        for args in [&["init", "-q"][..], &["add", "-f", "."]] {
            assert!(
                std::process::Command::new("git")
                    .current_dir(&root)
                    .args(args)
                    .status()?
                    .success()
            );
        }
        let db = rusqlite::Connection::open_in_memory()?;
        let index = || CodeIndex::new(&db, root.to_str().unwrap());
        index().refresh()?;
        let session = NavigationSession::default();
        for (suffix, expected) in [("", false), (" in QuotaPolicy", true)] {
            let query = format!("Fix submit_payment(order) failure{suffix}");
            let task = session.task_plan(index(), &query, false, Some("QuotaPolicy.md"))?;
            // Ordinary search can still include the policy in either case.
            let named = task.plan.items.iter().any(|e| {
                e.origin == Origin::Graph
                    && e.role == Role::Definition
                    && e.symbol == "QuotaPolicy"
                    && e.end == policy.lines().count()
            });
            assert_eq!(named, expected, "{query}");
        }
        Ok(())
    }
}
