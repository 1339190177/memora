//! Keep the verified plan only for the lifetime of a task request. The owner
//! measures the final response including other sources before issuing handles.
use super::*;
use std::ops::Range;

pub struct TaskPlan {
    plan: Plan,
    order: Vec<(usize, usize)>,
    pub files: Vec<String>,
    pub symbols: Vec<String>,
}

pub fn token_count(text: &str) -> usize {
    BPE.as_ref()
        .map_or(text.len(), |enc| enc.encode_ordinary(text).len())
}

impl TaskPlan {
    pub fn lines(&self) -> usize {
        self.order.len()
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
        verify_head(&self.plan.project, self.plan.head.as_deref())?;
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
    pub fn task_plan(
        &self,
        index: CodeIndex<'_>,
        query: &str,
        semantic: bool,
        history_path: Option<&str>,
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
        let head = crate::GitRepo::open(index.project)?.head()?;
        let allowed = visible(index.project)?;
        index.evidence_pool = true;
        let expanded = super::focus::expand(q);
        let mut symbols = Vec::new();
        let result = if allowed.iter().any(|p| TrackedTree::supports(Path::new(p))) {
            let mut result = index.search(q, 32, semantic, &[])?;
            if expanded != q && !result.literal_only {
                result = index.expand_bilingual(result, &expanded, 32)?;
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
        let mut plan = Plan {
            head,
            id: String::new(),
            project: index.project.into(),
            files: vec![],
            items: vec![],
            limit: 12,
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
        plan.collect(&index, &prompt, &allowed, result.as_ref(), true)?;
        plan.focus(&prompt);
        let order = plan.order();
        let mut files = Vec::new();
        for &(i, _) in &order {
            let path = &plan.files[i].path;
            if !files.contains(path) {
                files.push(path.clone());
            }
        }
        Ok(TaskPlan {
            plan,
            order,
            files,
            symbols,
        })
    }
}
