//! Opt-in CPU contention replay. See eval/indexing/embedding-budget.md.
use super::super::router::Router;
use super::*;
use memora_code::{CodeIndex, TrackedTree};
use memora_memory::MemoryStore;
use serde_json::json;
use std::env::var;

#[test]
#[ignore = "requires a disposable Pero checkout and a local llama-server"]
fn prepare() -> Result<()> {
    let root = var("MEMORA_BENCH_ROOT")?;
    let path = var("MEMORA_BENCH_DB")?;
    std::fs::File::create_new(&path)?;
    let db = MemoryStore::database(path)?;
    db.pragma_update(None, "journal_mode", "WAL")?;
    db.pragma_update(None, "cache_size", -65536)?;
    let port = var("MEMORA_BENCH_PORT")?.parse()?;
    memora_model::Settings {
        embedding: port,
        ..Default::default()
    }
    .save(&db)?;
    let index = CodeIndex::new(&db, &root);
    let tree = TrackedTree::read(&root)?;
    index.refresh_tree(&tree, |_, _| Ok(()))?;
    let digest = blake3::hash(&std::fs::read(var("MEMORA_BENCH_MODEL")?)?);
    index.bind_worktree(&tree, digest.as_bytes(), || Ok(()))?;
    let mut queue = index.automatic_queue(&[], &[])?;
    let client = embedding::client(15);
    // Freeze an identical nonempty semantic snapshot for every search.
    for _ in 0..8 {
        let batch = queue.take(false, 16, 3000)?.unwrap();
        let vectors = embedding::encode(&client, port, &batch.texts())?;
        queue.commit(batch, vectors)?;
    }
    println!("seeded {} vectors", queue.progress().symbol_vectors);
    Ok(())
}

fn ms(elapsed: Duration) -> f64 {
    elapsed.as_secs_f64() * 1000.
}

fn skip(queue: &mut AutoQueue<'_>, mut n: usize) -> Result<()> {
    while n > 0 {
        let b = queue.take(false, n.min(32), usize::MAX)?.unwrap();
        n -= b.texts().len();
    }
    Ok(())
}

#[test]
#[ignore = "requires the prepared benchmark database and a local llama-server"]
fn replay() -> Result<()> {
    let root = var("MEMORA_BENCH_ROOT")?;
    let port = var("MEMORA_BENCH_PORT")?.parse()?;
    let fixture = var("MEMORA_BENCH_DB")?;
    let cases = include_str!("../../../../eval/indexing/pero.tsv")
        .lines()
        .skip(1)
        .map(|l| l.split('\t').nth(2).unwrap())
        .collect::<Vec<_>>();
    let modes = var("MEMORA_BENCH_MODES").unwrap_or_else(|_| "legacy,time,256,768,3000".into());
    let host = Mutex::new(Models::default());
    let delay_ms = var("MEMORA_BENCH_OFFSET_MS").map_or(Ok(15), |s| s.parse::<u64>())?;
    let dual = var("MEMORA_BENCH_DUAL").as_deref() == Ok("1");
    if dual {
        let db = rusqlite::Connection::open_with_flags(
            &fixture,
            rusqlite::OpenFlags::SQLITE_OPEN_READ_ONLY,
        )?;
        let mut h = host.lock().unwrap();
        h.start_embedding_for_bench(&db, &var("MEMORA_BENCH_MODEL")?)?;
        for _ in 0..100 {
            if std::net::TcpStream::connect(("127.0.0.1", port)).is_ok() {
                break;
            }
            thread::sleep(Duration::from_millis(100));
        }
        let (pid, _) = h
            .managed_embedding()
            .ok_or_else(|| anyhow::anyhow!("managed model exited"))?;
        let (_, aux) = h.helper(pid)?;
        for p in [port, aux] {
            for _ in 0..100 {
                if embedding::encode(&embedding::client(5), p, &["hello"]).is_ok() {
                    break;
                }
                thread::sleep(Duration::from_millis(100));
            }
            embedding::encode(&embedding::client(5), p, &["hello"])?;
        }
    }
    for mode in modes.split(',') {
        let policy = match mode {
            "legacy" => Policy::Legacy,
            "scheduled" => Policy::Scheduled,
            "interactive" => Policy::Interactive,
            "time" => Policy::Time,
            b => Policy::Fixed(b.parse()?),
        };
        let mixed = var("MEMORA_BENCH_MIXED").as_deref() == Ok("1");
        ensure!(
            mixed || !matches!(policy, Policy::Scheduled | Policy::Interactive),
            "scheduled and interactive require MEMORA_BENCH_MIXED=1"
        );
        let dir = tempfile::tempdir()?;
        let copy = dir.path().join("replay.db");
        std::fs::copy(&fixture, &copy)?;
        let db = MemoryStore::database(copy)?;
        let mut read = rusqlite::Connection::open_with_flags(
            &fixture,
            rusqlite::OpenFlags::SQLITE_OPEN_READ_ONLY,
        )?;
        let index = CodeIndex::new(&db, &root);
        let router = Router::default();

        let (endpoint, epoch) = router.bind(&mut host.lock().unwrap(), port)?;
        if dual {
            let (pid, port) = host.lock().unwrap().helper(endpoint.pid)?;
            router.set_helper(
                endpoint.pid,
                Endpoint {
                    pid,
                    port,
                    launch: endpoint.launch,
                },
            );
        }
        let (tx, rx) = mpsc::channel();
        let mut lane = Lane::start(false, true, tx)?;
        let mut queue = index.automatic_queue(&[], &[])?;
        if let Ok(seconds) = var("MEMORA_BENCH_ETA_SECS") {
            let duration = Duration::from_secs(seconds.parse()?);
            let ceiling = var("MEMORA_BENCH_CEILING").map_or(Ok(32), |s| s.parse::<usize>())?;
            ensure!((1..=32).contains(&ceiling));
            lane.budget = Budget::new(policy, true, false);
            let start = Instant::now();
            let mut next = start;
            let mut first = true;
            let mut tail = false;
            let mut questions = cases.iter().cycle();
            while start.elapsed() < duration {
                let mut foreground_ms = 0.;
                if Instant::now() >= next {
                    let t = Instant::now();
                    if first {
                        let encode = |port, text: &str| router.encode(&host, port, text);
                        let r = CodeIndex::new(&read, &root)
                            .with_query_encoder(&encode)
                            .search("AppChatScope", 12, true, &[])?;
                        ensure!(
                            r.hits.first().is_some_and(
                                |h| h.location.path == "crates/pero-contracts/src/app_chat.rs"
                            ),
                            "wrong probe top hit"
                        );
                        println!("FIRST {}", ms(start.elapsed()));
                        first = false;
                    } else {
                        let r = measure_search(
                            &read,
                            &root,
                            &router,
                            &host,
                            questions.next().unwrap(),
                        )?;
                        ensure!(
                            r["ok"] == true && r["semantic"] == true,
                            "query failed: {r}"
                        );
                    }
                    foreground_ms = ms(t.elapsed());
                    next = t + Duration::from_millis(1000);
                }
                if !tail && queue.depths().file_open() == 0 {
                    queue.order_background_tail(&[])?;
                    tail = true;
                }
                let Some((batch, plan)) = lane.take(
                    &mut queue,
                    false,
                    router.interactive(),
                    schedule::DEFAULT_BATCH_BUDGET,
                    ceiling,
                )?
                else {
                    break;
                };
                let kind = batch.kind();
                let n = batch.texts().len();
                let copies = batch.copies();
                let bytes = batch.bytes();
                let permit = router.primary.background(epoch, || true).unwrap();
                lane.send(endpoint, batch, permit, plan)?;
                let done = rx.recv_timeout(Duration::from_secs(20))?;
                let (vectors, tokens) = done.result?;
                let actual = tokens.unwrap_or_else(|| done.batch.tokens());
                lane.model.observe(n, actual, done.elapsed);
                lane.budget.observe(kind, bytes, tokens, done.elapsed);
                queue.commit(done.batch, vectors)?;
                println!(
                    "ETA {} {kind} {n} {copies} {actual} {} {foreground_ms}",
                    ms(start.elapsed()),
                    ms(done.elapsed)
                );
            }
            continue;
        }
        // Fixed source windows, identical across policies. In the mixed
        // replay the reader starts at the selected offset into each window.
        let (blocks, width, spacing) = if mixed {
            (20, 16, [200, 3600])
        } else {
            (6, 32, [710, 12500])
        };
        let mut questions = cases.iter().enumerate();
        for (priority, spacing) in [Priority::Modules, Priority::Brief]
            .into_iter()
            .zip(spacing)
        {
            while queue.priority() != Some(priority) {
                ensure!(
                    queue.take(false, 32, usize::MAX)?.is_some(),
                    "missing benchmark inputs"
                );
            }
            lane.budget = Budget::new(policy, true, false);
            let mut digest = blake3::Hasher::new();
            for block in 0..blocks {
                if block > 0 {
                    skip(&mut queue, spacing - width)?;
                }
                let mut remaining = width;
                while remaining > 0 {
                    let start = Instant::now();
                    let interactive = router.interactive();
                    let (batch, plan) = if lane.budget.scheduled() {
                        lane.take(
                            &mut queue,
                            false,
                            interactive,
                            schedule::DEFAULT_BATCH_BUDGET,
                            remaining.min(32),
                        )?
                        .unwrap()
                    } else {
                        let plan = lane.budget.plan(queue.next_kind().unwrap(), interactive);
                        (
                            queue
                                .take(false, remaining.min(plan.count), plan.bytes)?
                                .unwrap(),
                            plan,
                        )
                    };
                    assert_eq!(batch.priority(), priority);
                    let kind = batch.kind();
                    let n = batch.texts().len();
                    let bytes = batch.bytes();
                    for text in batch.texts() {
                        digest.update(text.as_bytes());
                        digest.update(&[0]);
                    }
                    let predicted = lane.budget.predict(kind, bytes);
                    let permit = router.primary.background(epoch, || true).unwrap();
                    lane.send(endpoint, batch, permit, plan)?;
                    let question = if mixed && remaining == width {
                        questions.next()
                    } else {
                        None
                    };
                    let (tokens, infer, query) = thread::scope(|scope| -> Result<_> {
                        let (read, root, router, host) = (&mut read, &root, &router, &host);
                        let query = question.map(|(id, q)| {
                            scope.spawn(move || {
                                thread::sleep(Duration::from_millis(delay_ms));
                                measure_search(read, root, router, host, q).map(|row| (id, row))
                            })
                        });
                        let done = rx.recv_timeout(Duration::from_secs(20))?;
                        let (vectors, tokens) = done.result?;
                        lane.model.observe(
                            n,
                            tokens.unwrap_or_else(|| done.batch.tokens()),
                            done.elapsed,
                        );
                        lane.budget.observe(kind, bytes, tokens, done.elapsed);
                        queue.commit(done.batch, vectors)?;
                        Ok((
                            tokens,
                            ms(done.elapsed),
                            query.map(|t| t.join().unwrap()).transpose()?,
                        ))
                    })?;
                    let elapsed = ms(start.elapsed());
                    if let Some((id, mut row)) = query {
                        row["phase"] = json!("search");
                        row["mode"] = json!(mode);
                        row["kind"] = json!(kind);
                        row["id"] = json!(id + 1);
                        row["target"] = json!(plan.target_ms);
                        row["infer"] = json!(infer);
                        println!("{row}");
                    }
                    println!(
                        "{}",
                        json!({"mode":mode,"phase":kind,"n":n,"tokens":tokens,"bytes":bytes,"ms":elapsed,"infer":infer,"target":plan.target_ms,"predicted":predicted})
                    );
                    remaining -= n;
                }
            }
            println!(
                "{}",
                json!({"mode":mode,"phase":"hash","kind":format!("{priority:?}"),"digest":digest.finalize().to_string()})
            );
        }
        // A separate read snapshot avoids changing semantic coverage across
        // policies. Inject the same queries into identical input windows.
        if mixed {
            continue;
        }
        let search = CodeIndex::new(&read, &root);
        let mut queue = search.automatic_queue(&[], &[])?;
        while queue.priority() != Some(Priority::Brief) {
            ensure!(
                queue.take(false, 32, usize::MAX)?.is_some(),
                "no brief summaries"
            );
        }
        lane.budget = Budget::new(policy, true, false);
        for (i, q) in cases.iter().enumerate() {
            let plan = lane.budget.plan("brief", router.interactive());
            let batch = queue.take(false, plan.count, plan.bytes)?.unwrap();
            let n = batch.texts().len();
            let bytes = batch.bytes();
            let predicted = lane.budget.predict("brief", bytes);
            let permit = router.primary.background(epoch, || true).unwrap();
            lane.send(endpoint, batch, permit, plan)?;
            thread::sleep(Duration::from_millis(delay_ms));
            let mut row = measure_search(&read, &root, &router, &host, q)?;
            let done = rx.recv_timeout(Duration::from_secs(20))?;
            let (_, tokens) = done.result?;
            lane.budget.observe("brief", bytes, tokens, done.elapsed);
            row.as_object_mut().unwrap().extend(json!({"mode":mode,"phase":"search","id":i+1,"n":n,"tokens":tokens,"bytes":bytes,"infer":ms(done.elapsed),"target":plan.target_ms,"predicted":predicted}).as_object().unwrap().clone());
            println!("{row}");
            skip(&mut queue, 32 - n)?;
        }
    }
    Ok(())
}

fn measure_search(
    read: &rusqlite::Connection,
    root: &str,
    router: &Router,
    host: &Mutex<Models>,
    q: &str,
) -> Result<serde_json::Value> {
    let timings = Mutex::new(Vec::new());
    let encode = |p, text: &str| {
        let start = Instant::now();
        let result = router.encode(host, p, text);
        timings
            .lock()
            .unwrap()
            .push((ms(start.elapsed()), result.is_ok()));
        result
    };
    let start = Instant::now();
    let result = CodeIndex::new(read, root)
        .with_query_encoder(&encode)
        .search(q, 12, true, &[])?;
    let elapsed = ms(start.elapsed());

    let timings = timings.into_inner().unwrap();
    let first = timings.first().expect("query skipped encoding");
    Ok(
        json!({"ms":elapsed,"encode":first.0,"calls":timings.len(),"ok":timings.iter().all(|t|t.1),"semantic":result.semantic,"hits":result.hits.len()}),
    )
}
