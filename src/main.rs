use anyhow::{Context, Result, ensure};
use clap::{Parser, Subcommand};
use memora::mcp;
use memora::{Kind, MemoraService, Proposal, Review, State};

#[derive(Clone, Copy, clap::ValueEnum)]
enum KindArg {
    Episodic,
    Semantic,
    Procedural,
    Decision,
    Preference,
    Constraint,
}

impl From<KindArg> for Kind {
    fn from(value: KindArg) -> Self {
        match value {
            KindArg::Episodic => Self::Episodic,
            KindArg::Semantic => Self::Semantic,
            KindArg::Procedural => Self::Procedural,
            KindArg::Decision => Self::Decision,
            KindArg::Preference => Self::Preference,
            KindArg::Constraint => Self::Constraint,
        }
    }
}

#[derive(Clone, Copy, clap::ValueEnum)]
enum ReviewArg {
    Approve,
    Reject,
    Revoke,
    Reopen,
}

impl From<ReviewArg> for Review {
    fn from(value: ReviewArg) -> Self {
        match value {
            ReviewArg::Approve => Self::Approve,
            ReviewArg::Reject => Self::Reject,
            ReviewArg::Revoke => Self::Revoke,
            ReviewArg::Reopen => Self::Reopen,
        }
    }
}
use std::{
    path::PathBuf,
    time::{Duration, SystemTime, UNIX_EPOCH},
};

#[derive(Clone, Copy, clap::ValueEnum)]
enum RerankMode {
    Always,
    Auto,
    /// Local Laya Code R2 over the first 12 candidates.
    Laya,
    /// R2 with one adaptive graph expansion.
    Gar,
    /// Fuse Chinese and local English retrieval without a hosted model.
    #[cfg(feature = "jev")]
    Bilingual,
    /// Send uncertain queries and code excerpts to TypeSafe for Noul scoring.
    #[cfg(feature = "jev")]
    Jev,
}

#[derive(Parser)]
#[command(
    version,
    about = "A local, project-bound memory center for coding agents"
)]
struct Args {
    #[arg(long)]
    project: Option<PathBuf>,
    #[arg(long)]
    db: Option<PathBuf>,
    #[arg(long)]
    home: Option<PathBuf>,
    #[command(subcommand)]
    command: Command,
}
#[derive(Subcommand)]
enum CodeGraph {
    /// Look up a definition by name.
    Def {
        symbol: String,
        #[arg(long)]
        file: Option<String>,
    },
    /// Explain a symbol with its callers and callees.
    Explain {
        symbol: String,
        #[arg(long)]
        file: Option<String>,
    },
    /// List callers or callees of one symbol.
    Neighbors {
        symbol: String,
        #[arg(long)]
        file: Option<String>,
        #[arg(long, default_value = "CALLS")]
        relation: String,
        #[arg(long, default_value = "both")]
        direction: String,
        #[arg(long, default_value_t = 1)]
        depth: usize,
    },
    /// Blast radius for changing one symbol.
    Impact {
        symbol: String,
        #[arg(long)]
        file: Option<String>,
        #[arg(long, default_value_t = 2)]
        depth: usize,
    },
    /// Entity-level semantic diff for a commit against its first parent.
    Commit { rev: String },
    /// Entity-level semantic diff between two refs.
    Diff {
        #[arg(long)]
        base: String,
        #[arg(long)]
        head: String,
    },
    /// Export the working-tree graph as NDJSON.
    Snapshot {
        /// Read a committed Git revision instead of the working tree.
        #[arg(long)]
        head: Option<String>,
    },
    /// Export symbol records as NDJSON.
    Symbols {
        #[arg(long)]
        file: Option<String>,
        /// Read a committed Git revision instead of the working tree.
        #[arg(long)]
        head: Option<String>,
    },
    /// Export relation records as NDJSON.
    Edges {
        #[arg(long)]
        from: Option<String>,
        #[arg(long)]
        to: Option<String>,
        #[arg(long)]
        relation: Option<String>,
        /// Read a committed Git revision instead of the working tree.
        #[arg(long)]
        head: Option<String>,
    },
    /// Report working-tree index coverage.
    Health,
    /// Report supported languages, relations, and graph features.
    Capabilities,
}

#[derive(Subcommand)]
enum Command {
    /// List source paths without persisting their contents.
    Discover {
        #[arg(long)]
        archives: bool,
    },
    /// Import local history. All new items start pending.
    Scan {
        #[arg(long)]
        archives: bool,
    },
    /// Repeat scans in the foreground until stopped.
    Watch {
        #[arg(long,default_value_t=60,value_parser=clap::value_parser!(u64).range(1..))]
        seconds: u64,
        #[arg(long)]
        archives: bool,
    },
    /// Show live source and distinct memory counts by agent.
    Sources,
    /// Index tracked source files in the current Git working tree.
    CodeIndex {
        /// Also compute vectors with the configured local embedding model.
        #[arg(long)]
        embed: bool,
    },
    /// Inspect incoming and outgoing imports for a project-relative file.
    CodeDeps {
        path: String,
    },
    /// Find definitions, call sites and optional local conversation evidence.
    /// Graph verbs live under the same command: `memora code def|explain|neighbors|impact|commit|diff|snapshot|symbols|edges|health|capabilities`.
    Code {
        query: Option<String>,
        #[arg(long, default_value_t = 8)]
        limit: usize,
        /// Search local conversations as well, including unreviewed messages.
        #[arg(long)]
        history: bool,
        /// Disable code vector search.
        #[arg(long)]
        lexical: bool,
        /// Experimental. Wait up to 600 ms for up to 16 body vectors from the active workbench.
        #[arg(long, conflicts_with_all = ["lexical", "rerank", "rerank_full"])]
        refine: bool,
        /// Disable call and reverse import expansion while keeping caller and callee links.
        #[arg(long)]
        no_expand: bool,
        /// Include extractive purpose summaries and experimental module-based query expansion.
        #[arg(long)]
        modules: bool,
        /// Rerank with local chat (default), Laya Code R2 or graph-assisted R2.
        /// `--rerank=auto` skips the model for a clear semantic winner. A graph-supported
        /// first result can still be kept without a chat call.
        #[arg(long, value_enum, num_args=0..=1, require_equals=true, default_missing_value="always", conflicts_with_all=["lexical", "rerank_full", "refine"])]
        rerank: Option<RerankMode>,
        /// Compare full excerpts even when the graph suggests an answer.
        #[arg(long, conflicts_with_all = ["lexical", "rerank", "refine"])]
        rerank_full: bool,
        #[command(subcommand)]
        graph: Option<CodeGraph>,
    },
    /// Local inspection includes historical and pending records.
    Search {
        query: String,
        #[arg(long, default_value_t = 10)]
        limit: usize,
        #[arg(long)]
        active: bool,
    },
    /// Search imported conversation messages locally, including unapproved history.
    Sessions {
        #[arg(default_value = "")]
        query: String,
        #[arg(long)]
        agent: Option<String>,
        #[arg(long, default_value_t = 20)]
        limit: u32,
        #[arg(long, default_value_t = 0)]
        offset: u32,
    },
    /// Inspect a local session search occurrence, with nearby and closing messages.
    Session {
        occurrence: i64,
        #[arg(long, default_value_t = 3)]
        before: usize,
        #[arg(long, default_value_t = 4)]
        after: usize,
    },
    Inbox {
        #[arg(long, default_value_t = 20)]
        limit: usize,
    },
    Recall {
        task: String,
        #[arg(long, default_value_t = 4096)]
        budget: usize,
        #[arg(long = "file")]
        files: Vec<String>,
        #[arg(long = "symbol")]
        symbols: Vec<String>,
        /// Include ranking signals and reasons for exclusions (local only).
        #[arg(long)]
        trace: bool,
    },
    Explain {
        id: i64,
    },
    Store {
        content: String,
        #[arg(long, value_enum, default_value = "semantic")]
        kind: KindArg,
        #[arg(long)]
        topic: Option<String>,
        #[arg(long)]
        replaces: Option<i64>,
        #[arg(long)]
        valid_until: Option<i64>,
    },
    Review {
        id: i64,
        action: ReviewArg,
    },
    /// Propose a concise summary grounded in one or more imported observations.
    Distill {
        content: String,
        #[arg(required = true)]
        observations: Vec<i64>,
        #[arg(long, value_enum, default_value = "procedural")]
        kind: KindArg,
    },
    /// Propose a brief from imported evidence with a local llama.cpp model.
    Consolidate {
        /// Override the local chat port saved in the workbench (default 18884).
        #[arg(long)]
        port: Option<u16>,
    },
    /// Index active memories and current suggestions on local Qwen3. Include raw observations only on request.
    Embed {
        /// Also build English search translations of current summaries on the configured chat port.
        #[arg(long)]
        english: bool,
        #[arg(long)]
        history: bool,
    },
    Reindex,
    /// Open Review Inbox and Context Lab on loopback.
    #[cfg(feature = "web")]
    Web {
        #[arg(long, default_value_t = 0)]
        port: u16,
    },
    /// Serve project-scoped MCP over stdio. No scan or approval tools.
    Mcp {
        #[arg(long, default_value = "mcp")]
        agent: String,
        /// Allow this client to search source excerpts in the selected Git project.
        #[arg(long)]
        code: bool,
    },
}
fn now() -> i64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap()
        .as_secs() as i64
}
fn output(data: impl serde::Serialize) -> Result<()> {
    println!("{}", serde_json::to_string_pretty(&data)?);
    Ok(())
}
fn main() -> Result<()> {
    let args = Args::parse();
    let home = args.home.or_else(std::env::home_dir).context("no home")?;
    let db = if let Some(path) = args.db {
        path
    } else {
        memora::default_database(&home)?
    };
    #[cfg(feature = "web")]
    if let Command::Web { port } = args.command {
        let app = memora::web::Workbench::open(db, home, args.project, port)?;
        println!("{}", app.url());
        let models = app.models.clone();
        std::thread::spawn(move || {
            let rt = tokio::runtime::Builder::new_current_thread()
                .enable_all()
                .build()
                .unwrap();
            rt.block_on(async {
                #[cfg(unix)]
                {
                    let mut term =
                        tokio::signal::unix::signal(tokio::signal::unix::SignalKind::terminate())
                            .unwrap();
                    tokio::select! {_=term.recv()=>(),_=tokio::signal::ctrl_c()=>()}
                }
                #[cfg(not(unix))]
                let _ = tokio::signal::ctrl_c().await;
            });
            models.lock().unwrap().stop_all();
            std::process::exit(0);
        });
        app.run();
        return Ok(());
    }
    let mut service = MemoraService::open(&db, args.project.unwrap_or_else(|| PathBuf::from(".")))?;
    let t = now();
    match args.command {
        Command::Discover { archives } => output(service.discover(&home, archives)),
        Command::Scan { archives } => {
            let report = service.scan(&home, archives, t)?;
            output(&report)?;
            ensure!(
                report.errors.is_empty(),
                "some sources failed, see scan report"
            );
            Ok(())
        }
        Command::Watch { seconds, archives } => loop {
            output(service.scan(&home, archives, now())?)?;
            std::thread::sleep(Duration::from_secs(seconds));
        },
        Command::CodeDeps { path } => output(service.engine().code_index().dependencies(&path)?),
        Command::CodeIndex { embed } => {
            let engine = service.engine();
            let index = engine.code_index();
            let mut report = index.refresh()?;
            if embed {
                report.embedded = index.embed()?;
            }
            output(report)
        }
        Command::Code {
            query,
            limit,
            history,
            lexical,
            refine,
            no_expand,
            modules,
            rerank,
            rerank_full,
            graph,
        } => {
            if let Some(graph) = graph {
                return match graph {
                    CodeGraph::Def { symbol, file } => {
                        output(service.code_def(&symbol, file.as_deref())?)
                    }
                    CodeGraph::Explain { symbol, file } => {
                        output(service.code_explain(&symbol, file.as_deref())?)
                    }
                    CodeGraph::Neighbors {
                        symbol,
                        file,
                        relation,
                        direction,
                        depth,
                    } => output(service.code_neighbors(
                        &symbol,
                        file.as_deref(),
                        &relation,
                        &direction,
                        depth,
                    )?),
                    CodeGraph::Impact {
                        symbol,
                        file,
                        depth,
                    } => output(service.code_impact(&symbol, file.as_deref(), depth)?),
                    CodeGraph::Commit { rev } => output(service.code_commit(&rev)?),
                    CodeGraph::Diff { base, head } => output(service.code_diff(&base, &head)?),
                    CodeGraph::Snapshot { head } => {
                        let snapshot = match head {
                            Some(revision) => service.code_snapshot_head(&revision)?,
                            None => service.code_snapshot()?,
                        };
                        print!("{snapshot}");
                        Ok(())
                    }
                    CodeGraph::Symbols { file, head } => {
                        let symbols = match head {
                            Some(revision) => {
                                service.code_symbols_head(&revision, file.as_deref())?
                            }
                            None => service.code_symbols(file.as_deref())?,
                        };
                        print!("{symbols}");
                        Ok(())
                    }
                    CodeGraph::Edges {
                        from,
                        to,
                        relation,
                        head,
                    } => {
                        let edges = match head {
                            Some(revision) => service.code_edges_head(
                                &revision,
                                from.as_deref(),
                                to.as_deref(),
                                relation.as_deref(),
                            )?,
                            None => service.code_edges(
                                from.as_deref(),
                                to.as_deref(),
                                relation.as_deref(),
                            )?,
                        };
                        print!("{edges}");
                        Ok(())
                    }
                    CodeGraph::Health => output(service.code_health()?),
                    CodeGraph::Capabilities => output(service.code_capabilities()),
                };
            }
            let query = query.context("provide a search query or a graph subcommand")?;
            let engine = service.engine();
            let options = memora::code::CodeOptions {
                limit,
                semantic: !lexical,
                history,
                expand: !no_expand,
                modules,
            };
            output(if refine {
                engine.code_refined(&query, options, t)?
            } else if rerank_full {
                engine.code_reranked_full(&query, options, t)?
            } else if let Some(mode) = rerank {
                #[cfg(feature = "jev")]
                if matches!(mode, RerankMode::Bilingual | RerankMode::Jev) {
                    return output(memora::jev::search(
                        &engine,
                        &query,
                        options,
                        t,
                        matches!(mode, RerankMode::Jev),
                    )?);
                }
                let policy = match mode {
                    #[cfg(feature = "jev")]
                    RerankMode::Bilingual | RerankMode::Jev => unreachable!(),
                    RerankMode::Always => memora::code::RerankPolicy::Always,
                    RerankMode::Laya => memora::code::RerankPolicy::Laya,
                    RerankMode::Gar => memora::code::RerankPolicy::Gar,
                    RerankMode::Auto => memora::code::RerankPolicy::Auto,
                };
                engine.code_with_rerank_policy(&query, options, t, policy)?
            } else {
                engine.code_with_options(&query, options, t)?
            })
        }
        Command::Search {
            query,
            limit,
            active,
        } => output(service.search(Some(&query), active.then_some(State::Active), limit, t)?),
        Command::Embed { history, english } => {
            let coverage = service.embed(history, t, |done, total| {
                eprintln!("Embedding {done}/{total}")
            })?;
            if english {
                let changed = service
                    .index_english(t, |n, total| eprintln!("English summaries {n}/{total}"))?;
                eprintln!("English summaries updated: {changed}");
            }
            output(coverage)
        }
        Command::Sources => output(service.counts()?),
        Command::Inbox { limit } => output(service.inbox(limit, t)?),
        Command::Recall {
            task,
            budget,
            files,
            symbols,
            trace,
        } => {
            let request = memora::ContextRequest {
                task,
                files,
                symbols,
                budget,
                limit: None,
            };
            if trace {
                output(service.engine().inspect(&request, t)?)
            } else {
                output(service.context(&request, t)?)
            }
        }
        Command::Sessions {
            query,
            agent,
            limit,
            offset,
        } => output(service.engine().search_sessions(
            &memora::session::SessionQuery {
                query: &query,
                agent: agent.as_deref(),
                kind: None,
                limit,
                offset,
            },
            t,
        )?),
        Command::Session {
            occurrence,
            before,
            after,
        } => output(service.engine().session_window(occurrence, before, after)?),
        Command::Explain { id } => output(service.explain(id, t)?),
        Command::Store {
            content,
            kind,
            topic,
            replaces,
            valid_until,
        } => output(service.propose(
            "local",
            Proposal {
                content,
                kind: kind.into(),
                topic,
                replaces,
                valid_until,
            },
            t,
        )?),
        Command::Review { id, action } => output(service.review(id, action.into(), "local", t)?),
        Command::Distill {
            content,
            observations,
            kind,
        } => output(service.distill("local", observations, content, kind.into(), t)?),
        #[cfg(feature = "web")]
        Command::Web { .. } => unreachable!(),
        Command::Consolidate { port } => output(
            service.consolidate_with_port(port, |i, n| eprintln!("Local inference {i}/{n}"))?,
        ),
        Command::Reindex => service.reindex(),
        Command::Mcp { agent, code } => mcp::serve_with_code(service.into(), agent, code),
    }
}
