//! Lexical matches plus local model vocabulary, filtered before ranking.
use crate::{
    Memory,
    domain::query,
    store::{READ, SCOPED, memory},
};
use anyhow::Result;
use rusqlite::{Connection, params};
use std::collections::{BTreeSet, HashMap};

fn terms(s: &str) -> BTreeSet<String> {
    let mut words = BTreeSet::new();
    let mut latin = String::new();
    let mut prev = None;
    for c in s.chars().take(4096).chain([' ']) {
        let han = ('\u{3400}'..='\u{9fff}').contains(&c);
        if !han && c.is_alphanumeric() {
            latin.push(c.to_ascii_lowercase())
        } else if !latin.is_empty() {
            if latin.len() > 1
                && !matches!(
                    latin.as_str(),
                    "and"
                        | "the"
                        | "for"
                        | "what"
                        | "how"
                        | "our"
                        | "with"
                        | "are"
                        | "can"
                        | "does"
                        | "is"
                        | "of"
                        | "to"
                        | "in"
                        | "on"
                        | "we"
                        | "do"
                )
            {
                words.insert(std::mem::take(&mut latin));
            }
            latin.clear()
        }
        if han && let Some(p) = prev {
            let word = format!("{p}{c}");
            if !matches!(
                word.as_str(),
                "什么"
                    | "如何"
                    | "应该"
                    | "我们"
                    | "哪些"
                    | "项目"
                    | "需要"
                    | "必须"
                    | "怎么"
                    | "可以"
                    | "是否"
            ) {
                words.insert(word);
            }
        }
        prev = han.then_some(c);
    }
    words
}

pub(crate) fn ranked(
    db: &Connection,
    project: &str,
    task: &str,
    now: i64,
    mixed: bool,
) -> Result<Vec<Memory>> {
    #[cfg(feature = "local-model")]
    let scores = match crate::embedding::scores(db, project, task, now, mixed) {
        Ok(scores) => scores,
        Err(_) => {
            let mut hits = blend(db, project, task, now, mixed, &Default::default())?;
            hits.truncate(crate::rerank::LIMIT);
            return Ok(hits);
        }
    };
    #[cfg(not(feature = "local-model"))]
    let scores = Default::default();
    let hits = blend(db, project, task, now, mixed, &scores)?;
    #[cfg(feature = "local-model")]
    if !scores.is_empty() {
        return Ok(crate::rerank::Rerank::default().select(db, task, hits));
    }
    Ok(hits)
}

const MIN_SIMILARITY: f32 = 0.44;
// Cross-language queries often have no literal overlap with the right summary.
// Protect both semantic routes before the bounded cross-encoder pass.
const SUMMARY_FLOOR: f32 = 0.40;
const PER_ROUTE: usize = 4;
pub(crate) struct Neighbors {
    pub ids: Vec<i64>,
    protected: BTreeSet<i64>,
}
impl Neighbors {
    pub fn load(db: &Connection, project: &str, scores: &HashMap<i64, f32>) -> Result<Self> {
        let mut summaries = BTreeSet::new();
        if !scores.is_empty() {
            let mut stmt = db.prepare(
                "SELECT b.id FROM brief_item b JOIN memory m USING(id)
                 WHERE m.project=? AND (b.rank IS NOT NULL OR m.state='active')",
            )?;
            for id in stmt.query_map([project], |row| row.get::<_, i64>(0))? {
                let id = id?;
                if scores.contains_key(&id) {
                    summaries.insert(id);
                }
            }
        }
        Ok(Self::select(scores, &summaries))
    }
    fn select(scores: &HashMap<i64, f32>, summaries: &BTreeSet<i64>) -> Self {
        let mut sorted = scores
            .iter()
            .filter(|(_, s)| **s >= SUMMARY_FLOOR)
            .map(|(&id, &s)| (id, s))
            .collect::<Vec<_>>();
        sorted.sort_by(|(a, x), (b, y)| y.total_cmp(x).then_with(|| b.cmp(a)));
        let dense = sorted
            .iter()
            .filter(|(_, s)| *s >= MIN_SIMILARITY)
            .map(|(id, _)| *id);
        let brief = sorted
            .iter()
            .map(|(id, _)| *id)
            .filter(|id| summaries.contains(id));
        let protected = dense
            .clone()
            .take(PER_ROUTE)
            .chain(brief.take(PER_ROUTE))
            .collect::<BTreeSet<_>>();
        let mut ids = sorted
            .iter()
            .map(|(id, _)| *id)
            .filter(|id| protected.contains(id))
            .collect::<Vec<_>>();
        ids.extend(dense.filter(|id| !protected.contains(id)));
        ids.truncate(64);
        Self { ids, protected }
    }
}

pub(crate) fn blend(
    db: &Connection,
    project: &str,
    task: &str,
    now: i64,
    mixed: bool,
    scores: &HashMap<i64, f32>,
) -> Result<Vec<Memory>> {
    let q = query(task)?;
    let top = Neighbors::load(db, project, scores)?;
    let keys = terms(task);
    let sql=format!("{SCOPED}{READ} WHERE (?3 OR status='active') AND (id IN
    (SELECT rowid FROM terms WHERE terms MATCH ?4) OR status='active' OR id IN(SELECT id FROM brief_item) OR id IN(SELECT value FROM json_each(?5)))");
    let mut exact =
        db.prepare("SELECT terms.rowid FROM terms JOIN memory m ON m.id=terms.rowid WHERE terms MATCH ? AND m.project=? ORDER BY bm25(terms),terms.rowid DESC")?;
    let order = exact
        .query_map([q.as_str(), project], |r| r.get::<_, i64>(0))?
        .collect::<rusqlite::Result<Vec<_>>>()?
        .into_iter()
        .enumerate()
        .map(|(n, id)| (id, n))
        .collect::<HashMap<_, _>>();
    let mut hints=db.prepare("SELECT coalesce(title,''),coalesce(aliases,''),coalesce(feedback,0) FROM (SELECT ? AS id) x LEFT JOIN brief_item b USING(id) LEFT JOIN recall_hint h ON h.memory_id=x.id")?;
    let mut rows = db.prepare(&sql)?;
    let mut hits = Vec::new();
    for r in rows.query_map(
        params![project, now, mixed, q, serde_json::to_string(&top.ids)?],
        memory,
    )? {
        let m = r?;
        let (title, aliases, feedback): (String, String, i32) =
            hints.query_row([m.id], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)))?;
        let lexical = order.get(&m.id);
        let text = terms(&format!("{title} {aliases} {}", m.content));
        let overlap = keys.intersection(&text).count();
        let cosine = scores.get(&m.id).copied().unwrap_or_default();
        if !top.protected.contains(&m.id)
            && cosine < MIN_SIMILARITY
            && lexical.is_none()
            && (overlap == 0
                || (overlap == 1 && keys.len() > 3 && terms(&aliases).is_disjoint(&keys)))
        {
            continue;
        }
        let dense = if cosine >= MIN_SIMILARITY {
            600 + ((cosine - MIN_SIMILARITY) * 4500.) as i32
        } else {
            0
        };
        let score = dense
            + lexical.map_or(0, |i| 1000 + 500 / (1 + *i as i32))
            + 250 * overlap.min(6) as i32
            + feedback * 300;
        hits.push((score, m))
    }
    hits.sort_by_key(|(score, m)| std::cmp::Reverse((*score, m.id)));
    // Preserve offline fallback order. Promote each semantic hit only once.
    #[cfg(feature = "local-model")]
    if let Some(tail) = hits.get_mut(crate::rerank::LIMIT..)
        && !top.protected.is_empty()
    {
        tail.sort_by_key(|(_, m)| !top.protected.contains(&m.id));
    }
    Ok(hits.into_iter().take(100).map(|(_, m)| m).collect())
}

#[cfg(all(test, feature = "local-model"))]
mod tests {
    use super::*;
    use crate::{Center, Kind, Proposal};

    #[test]
    fn cross_language_candidates_survive_literal_matches() -> Result<()> {
        let dir = tempfile::tempdir()?;
        let mut db = Center::open(":memory:", dir.path())?;
        let mut add = |content: String| {
            db.propose(
                "demo",
                Proposal {
                    kind: Kind::Decision,
                    content,
                    topic: None,
                    replaces: None,
                    valid_until: None,
                },
                1,
            )
        };
        let brief = add("数据库改动需要回退脚本".into())?;
        let dense = add("发布时保留回滚预案".into())?;
        let weak = add("已完成的其他事项".into())?;
        let mut scores = HashMap::from([(brief, 0.42), (dense, 0.73), (weak, 0.39)]);
        for i in 0..110 {
            scores.insert(add(format!("migration rollback unrelated log {i}"))?, 0.48);
        }
        db.db.execute(
            "INSERT INTO brief_item(id,title,rank) VALUES(?1,'决策',1),(?2,'清单',2)",
            params![brief, weak],
        )?;
        let run = |scores| blend(&db.db, &db.project, "migration rollback", 2, true, scores);
        let empty = Default::default();
        let plain = run(&empty)?;
        let results = run(&scores)?;
        let ids = results
            .iter()
            .take(crate::rerank::POOL)
            .map(|m| m.id)
            .collect::<Vec<_>>();
        assert!(ids.contains(&brief) && ids.contains(&dense));
        assert!(!results.iter().any(|m| m.id == weak));
        assert_eq!(ids.iter().collect::<BTreeSet<_>>().len(), ids.len());
        assert_eq!(
            &ids[..3],
            plain.iter().take(3).map(|m| m.id).collect::<Vec<_>>()
        );
        Ok(())
    }
}
