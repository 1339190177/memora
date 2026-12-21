use anyhow::{Context, Result, ensure};
use memora_context::ContextRequest;
use memora_memory::{Kind, MemoryStore, Proposal, Review, State};
use serde::Deserialize;
use serde_json::json;
use std::{
    collections::HashMap,
    fs::File,
    io::{BufRead, BufReader},
    time::Instant,
};

#[derive(Deserialize)]
struct Document {
    id: String,
    text: String,
}
#[derive(Deserialize)]
struct Question {
    id: String,
    question: String,
}
#[derive(Deserialize)]
struct Group {
    dataset: String,
    group: String,
    documents: Vec<Document>,
    questions: Vec<Question>,
}

// Frozen evaluation controls. Keep these identical across benchmark arms.
const EVALUATION_TIME: i64 = 2_000_000_000;
const RECALL_LIMIT: usize = 10;
const RECALL_BUDGET: usize = 2_000_000;

fn main() -> Result<()> {
    let mut args = std::env::args().skip(1);
    let input = args.next().context("expected a frozen JSONL input path")?;
    let mode = args.next().unwrap_or_else(|| "lexical".into());
    let dataset = args.next().unwrap_or_default();
    ensure!(
        matches!(mode.as_str(), "lexical" | "hybrid"),
        "expected lexical or hybrid mode"
    );
    let project = std::env::current_dir()?;
    let now = EVALUATION_TIME;
    for line in BufReader::new(File::open(input)?).lines() {
        let group: Group = serde_json::from_str(&line?)?;
        if !dataset.is_empty() && group.dataset != dataset {
            continue;
        }
        let mut store = MemoryStore::open(":memory:", &project)?;
        let mut ids: HashMap<i64, Vec<String>> = HashMap::new();
        let mut skipped = 0;
        let started = Instant::now();
        for doc in &group.documents {
            let proposal = Proposal {
                content: doc.text.clone(),
                kind: Kind::Episodic,
                topic: None,
                replaces: None,
                valid_until: None,
            };
            match store.propose("benchmark", proposal, now) {
                Ok(id) => {
                    if !ids.contains_key(&id) {
                        store.review(id, Review::Approve, "benchmark", now)?;
                    }
                    ids.entry(id).or_default().push(doc.id.clone());
                }
                Err(err) => {
                    skipped += 1;
                    eprintln!("skip {} {}: {err}", group.group, doc.id);
                }
            }
        }
        eprintln!(
            "{} {} records={} skipped={} ingest_ms={}",
            group.dataset,
            group.group,
            ids.len(),
            skipped,
            started.elapsed().as_millis()
        );
        if mode == "hybrid" {
            let mut settings = memora_memory::models::Settings::default();
            if let Ok(port) = std::env::var("MEMORA_BENCH_EMBEDDING_PORT") {
                settings.embedding = port
                    .parse()
                    .context("invalid MEMORA_BENCH_EMBEDDING_PORT")?;
            }
            settings.save(store.connection())?;
            let t = Instant::now();
            let coverage = store.embed(false, now, |done, total| {
                if done == total || done % 256 == 0 {
                    eprintln!("embed {done}/{total}");
                }
            })?;
            eprintln!(
                "embedding {} {} ms={}",
                group.group,
                serde_json::to_string(&coverage)?,
                t.elapsed().as_millis()
            );
        }
        let engine = memora_context::ContextEngine::for_store(&store);
        for q in group.questions {
            let request = ContextRequest {
                task: q.question.clone(),
                limit: Some(RECALL_LIMIT),
                budget: RECALL_BUDGET,
                ..Default::default()
            };
            let t = Instant::now();
            let trace = engine.inspect(&request, now)?;
            let recall_ms = t.elapsed().as_secs_f64() * 1000.;
            let t = Instant::now();
            let bm25 = store.search(Some(&q.question), Some(State::Active), RECALL_LIMIT, now)?;
            let bm25_ms = t.elapsed().as_secs_f64() * 1000.;
            let mapped = |values: &[i64]| values.iter().map(|id| &ids[id]).collect::<Vec<_>>();
            println!(
                "{}",
                json!({"dataset":group.dataset,"group":group.group,"id":q.id,"mode":trace.mode,"recall":mapped(&trace.context.selected),"recall_text":trace.context.text,"candidates10":mapped(&trace.candidates.iter().take(RECALL_LIMIT).map(|c| c.id).collect::<Vec<_>>()),"recall_ms":recall_ms,"bm25":mapped(&bm25.iter().map(|m|m.id).collect::<Vec<_>>()),"bm25_ms":bm25_ms,"returned":trace.context.selected.len(),"documents":group.documents.len(),"skipped":skipped})
            );
        }
    }
    Ok(())
}
