use anyhow::{Context, Result, ensure};
use clap::{Parser, Subcommand};
use memora::mcp;
use memora::{Kind, MemoraService, Proposal, Review, State};
mod agent_guide;
mod graph_cli;
#[cfg(feature = "p2p")]
mod p2p_cli;

#[derive(Clone, Copy, clap::ValueEnum)]
enum KindArg {
    Episodic,
    Semantic,
    Procedural,
    Decision,
    Preference,
    Constraint,
    ClosedNegative,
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
            KindArg::ClosedNegative => Self::ClosedNegative,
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
    io::{self, BufWriter, Write},
    path::{Path, PathBuf},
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

#[derive(Clone, Copy, clap::ValueEnum)]
enum ProfileArg {
    Full,
    Fast,
    #[value(name = "syntax-only")]
    SyntaxOnly,
}

impl From<ProfileArg> for memora::code::IndexProfile {
    fn from(value: ProfileArg) -> Self {
        match value {
            ProfileArg::Full => Self::Full,
            ProfileArg::Fast => Self::Fast,
            ProfileArg::SyntaxOnly => Self::SyntaxOnly,
        }
    }
}

#[derive(Clone, Copy, clap::ValueEnum)]
enum SnapshotFormat {
    Ndjson,
    #[value(name = "compact-ndjson")]
    CompactNdjson,
    Scip,
}

#[derive(clap::Args)]
struct SnapshotQueryArgs {
    /// Compact NDJSON snapshot to read.
    #[arg(long)]
    input: PathBuf,
    /// Exact stable ID, unqualified name, or qualified name.
    #[arg(long, required_unless_present = "from", value_parser = clap::builder::NonEmptyStringValueParser::new())]
    symbol: Option<String>,
    /// Stable ID whose outgoing relations should be returned.
    #[arg(long, value_parser = clap::builder::NonEmptyStringValueParser::new())]
    from: Option<String>,
    /// Restrict outgoing relations to this type.
    #[arg(long, requires = "from", value_parser = clap::builder::NonEmptyStringValueParser::new())]
    relation: Option<String>,
    /// Output format.
    #[arg(long = "format", value_parser = ["ndjson"], default_value = "ndjson")]
    _format: String,
}

#[derive(Parser)]
#[command(version, about)]
struct Args {
    /// Build or use the experimental Tantivy MAXSCORE accelerator for code-index, code and mcp --code.
    #[cfg(feature = "maxscore")]
    #[arg(long, global = true)]
    maxscore: bool,
    #[arg(long)]
    project: Option<PathBuf>,
    #[arg(long)]
    db: Option<PathBuf>,
    #[arg(long)]
    home: Option<PathBuf>,
    #[command(subcommand)]
    command: Command,
}
#[derive(clap::Args)]
struct GraphSourceArgs {
    /// Read a committed Git revision instead of the working tree.
    #[arg(long)]
    head: Option<String>,
    /// Exclude paths using a rule file. Relative paths resolve from the project.
    #[arg(long = "ignore-file")]
    ignore_files: Vec<PathBuf>,
    /// Re-include paths using a rule file. Relative paths resolve from the project.
    #[arg(long = "include-file")]
    include_files: Vec<PathBuf>,
}

impl GraphSourceArgs {
    fn navigation_rules(&self, project: &str) -> Result<memora::code::RevisionPathRules> {
        anyhow::ensure!(
            self.head.is_some() || (self.ignore_files.is_empty() && self.include_files.is_empty()),
            "--ignore-file and --include-file require --head for graph navigation"
        );
        self.rules(project)
    }

    fn rules(&self, project: &str) -> Result<memora::code::RevisionPathRules> {
        memora::code::RevisionPathRules::from_files(
            std::path::Path::new(project),
            &self.ignore_files,
            &self.include_files,
        )
    }
}

#[derive(Subcommand)]
enum CodeGraph {
    /// Install project instructions for agents using Memora Graph.
    Setup(agent_guide::GuideArgs),
    /// Preview the Memora Graph agent instructions.
    AgentGuide(agent_guide::GuideArgs),
    /// Look up a definition by name.
    Def {
        symbol: String,
        #[arg(long)]
        file: Option<String>,
        #[command(flatten)]
        revision: GraphSourceArgs,
    },
    /// Explain a symbol with its callers and callees.
    Explain {
        symbol: String,
        #[arg(long)]
        file: Option<String>,
        #[command(flatten)]
        revision: GraphSourceArgs,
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
        #[command(flatten)]
        revision: GraphSourceArgs,
    },
    /// Blast radius for changing one symbol.
    Impact {
        symbol: String,
        #[arg(long)]
        file: Option<String>,
        #[arg(long, default_value_t = 2)]
        depth: usize,
        #[command(flatten)]
        revision: GraphSourceArgs,
    },
    /// Analyze directory communities, hubs and dependency cycles in a committed revision.
    Architecture {
        #[command(flatten)]
        revision: GraphSourceArgs,
        #[arg(long, default_value_t = 1.0)]
        resolution: f64,
        #[arg(long, default_value_t = 0.5)]
        ambiguous_scale: f64,
        #[arg(long)]
        exclude_hubs_percentile: Option<f64>,
        #[arg(long, value_parser = ["json", "summary", "markdown"], default_value = "json")]
        format: String,
        /// Export the architecture Wiki to a versioned subdirectory here.
        #[arg(long, value_name = "DIRECTORY")]
        wiki: Option<PathBuf>,
        #[arg(long, value_name = "PATH")]
        output: Option<PathBuf>,
    },
    /// Find a directed or explicitly undirected relation path in a committed revision.
    Path {
        from: String,
        to: String,
        #[arg(long)]
        from_file: Option<String>,
        #[arg(long)]
        to_file: Option<String>,
        #[arg(long, default_value = "CALLS")]
        relation: String,
        #[arg(long)]
        undirected: bool,
        #[arg(long, default_value_t = 12)]
        max_hops: usize,
        #[command(flatten)]
        revision: GraphSourceArgs,
    },
    /// List the declarations in one committed source file.
    Outline {
        file: String,
        #[command(flatten)]
        revision: GraphSourceArgs,
    },
    /// Show resolved caller sites and possible unresolved AST call sites.
    Callers {
        symbol: String,
        #[arg(long)]
        file: Option<String>,
        #[arg(long, default_value_t = 50)]
        limit: usize,
        #[command(flatten)]
        revision: GraphSourceArgs,
    },
    /// Compare two or more locally available PR/branch heads against the same base.
    PrOverlap {
        #[arg(long)]
        base: String,
        #[arg(long = "head", required = true, num_args = 1)]
        heads: Vec<String>,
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
    /// Export a working-tree or committed graph snapshot.
    Snapshot {
        #[command(flatten)]
        revision: GraphSourceArgs,
        #[arg(long, value_enum, default_value = "full")]
        profile: ProfileArg,
        #[arg(long, value_enum, default_value = "ndjson")]
        format: SnapshotFormat,
        /// Write the artifact to this file instead of stdout.
        #[arg(long, value_name = "PATH")]
        output: Option<PathBuf>,
    },
    /// Query a saved compact snapshot.
    SnapshotQuery(SnapshotQueryArgs),
    /// Export symbol records as NDJSON.
    Symbols {
        #[arg(long)]
        file: Option<String>,
        #[command(flatten)]
        revision: GraphSourceArgs,
        #[arg(long, value_enum, default_value = "full")]
        profile: ProfileArg,
        /// Write the records to this file instead of stdout.
        #[arg(long, value_name = "PATH")]
        output: Option<PathBuf>,
    },
    /// Export relation records as NDJSON.
    Edges {
        #[arg(long)]
        from: Option<String>,
        #[arg(long)]
        to: Option<String>,
        #[arg(long)]
        relation: Option<String>,
        #[command(flatten)]
        revision: GraphSourceArgs,
        #[arg(long, value_enum, default_value = "full")]
        profile: ProfileArg,
        /// Write the records to this file instead of stdout.
        #[arg(long, value_name = "PATH")]
        output: Option<PathBuf>,
    },
    /// Report working-tree index coverage.
    Health,
    /// Report supported languages, relations, and graph features.
    Capabilities,
    /// Chronological semantic history for one symbol.
    History { symbol: String },
}

#[derive(Subcommand)]
enum MemoryGuideCmd {
    /// Install project instructions for agents using Memora Memory.
    Setup(agent_guide::GuideArgs),
    /// Preview the Memora Memory agent instructions.
    AgentGuide(agent_guide::GuideArgs),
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
    /// Configure project guidance for retrieving task context and prior decisions.
    Memory {
        #[command(subcommand)]
        action: MemoryGuideCmd,
    },
    /// Index tracked source files in the current Git working tree.
    CodeIndex {
        /// Keep the database journal mode instead of enabling WAL (e.g. on network storage).
        #[arg(long)]
        keep_journal_mode: bool,
        /// Merge definition and passage FTS segments across this database.
        #[arg(long)]
        optimize: bool,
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
    /// Serve project-scoped ACP over stdio for IDEs and coding agents.
    #[cfg(feature = "acp")]
    Acp,
    /// Serve project-scoped MCP over stdio. No scan or approval tools.
    Mcp {
        #[arg(long, default_value = "mcp")]
        agent: String,
        #[command(flatten)]
        tools: memora::mcp::ToolOptions,
        /// Provider-native session ID used to bind implicit handoff SessionRefs.
        #[arg(long)]
        session: Option<String>,
        /// Allow this client to search source excerpts in the selected Git project.
        #[arg(long)]
        code: bool,
    },
    /// Build, query, inspect, or review Domain IR, or assemble a task Context Pack.
    Knowledge {
        #[command(subcommand)]
        command: KnowledgeCmd,
    },
    /// Retrieve versioned implementation, tests, documentation, changes and approved rules.
    TaskContext {
        query: String,
        #[arg(long,default_value="auto",value_parser=["auto","what","why","should"])]
        intent: String,
        #[arg(long)]
        budget: Option<usize>,
        /// Also limit the whole response in cl100k_base tokens (512..32768).
        #[arg(long)]
        budget_tokens: Option<usize>,
        /// Include unreviewed local session excerpts. Never enabled for MCP.
        #[arg(long)]
        sessions: bool,
        #[arg(long)]
        lexical: bool,
        /// Opt into versioned evidence. Comma-separated code,history,knowledge,approved_memory.
        #[arg(long, value_delimiter = ',')]
        sources: Vec<String>,
        /// Fail if the current Git HEAD differs (requires --sources).
        #[arg(long, requires = "sources")]
        expected_head: Option<String>,
        /// Review this exact ancestor against --expected-head, on a clean tracked checkout.
        #[arg(long, requires_all = ["sources", "expected_head"])]
        review_base: Option<String>,
    },
    /// Assemble a task-driven Context Pack from Domain IR, memory, and code.
    ContextPack {
        query: String,
        #[arg(long, default_value = "auto")]
        mode: String,
        #[arg(long, default_value_t = 8192)]
        budget: usize,
        #[arg(long)]
        candidates: bool,
    },
    /// Create, transfer and resume structured session handoffs.
    Handoff {
        #[command(subcommand)]
        action: Box<HandoffCmd>,
    },
    /// Convert a native agent transcript into the universal session JSONL.
    SessionConvert {
        /// Native or universal session JSONL path.
        from: PathBuf,
        #[arg(long, default_value = "auto")]
        provider: String,
        #[arg(long, default_value = "universal")]
        to: String,
        /// Drop absolute workspace paths from the converted session.
        #[arg(long)]
        portable: bool,
    },
    /// Continue a conversation on this checkout, a worktree, or a portable bundle.
    Continue {
        /// Native or universal session JSONL path.
        #[arg(long)]
        from: PathBuf,
        #[arg(long, default_value = "auto")]
        provider: String,
        /// local, worktree, or bundle. cloud is accepted as bundle.
        #[arg(long, default_value = "local")]
        on: String,
        #[arg(long)]
        name: Option<String>,
        #[arg(long)]
        branch: Option<String>,
        /// fail, stash, or keep when a local checkout is dirty.
        #[arg(long, default_value = "fail")]
        dirty: String,
        /// Copy uncommitted changes into a new worktree.
        #[arg(long)]
        include_uncommitted: bool,
    },
    /// Record, correlate and review native work checkpoints.
    Checkpoint {
        #[command(subcommand)]
        action: CheckpointCmd,
    },
    /// Verify evidence hashes, code loci, and store integrity.
    Verify,
    /// Build and query the Markdown and code graph, or traverse project history.
    Graph {
        #[command(subcommand)]
        action: GraphCmd,
    },
    /// Distill recurring session and checkpoint patterns into pending review items.
    Patterns {
        #[command(subcommand)]
        action: PatternsCmd,
    },
    /// Inspect or sweep confirmed-memory lifecycle health without deleting records.
    Lifecycle {
        #[command(subcommand)]
        action: LifecycleCmd,
    },
    /// List memories and decisions anchored to a file path or symbol.
    Anchored {
        #[arg(long)]
        path: Option<String>,
        #[arg(long)]
        stable_id: Option<String>,
        #[arg(long)]
        symbol: Option<String>,
        /// Include pending and inactive records. MCP returns approved records only.
        #[arg(long)]
        all: bool,
    },
    /// Bind an optional code locus to a memory record.
    Locus {
        id: i64,
        #[arg(long)]
        path: String,
        #[arg(long)]
        stable_id: Option<String>,
        #[arg(long)]
        symbol: Option<String>,
        #[arg(long)]
        body_hash: Option<String>,
        #[arg(long)]
        file_digest: Option<String>,
        #[arg(long)]
        signature: Option<String>,
    },
    /// Silent harness hooks for coding agents.
    Hook {
        #[command(subcommand)]
        action: HookCmd,
    },
}

#[derive(Subcommand)]
enum HookCmd {
    /// Return approved memories relevant to an upcoming edit.
    PreEdit,
    /// Return approved failure-related memories after a command fails.
    PostFailure,
}

#[derive(Subcommand)]
enum KnowledgeCmd {
    /// Preview indexed Rust operation facts and domain candidates. Only --stage writes model proposals.
    Discover {
        /// Project-relative directory or file. Defaults to the whole project.
        #[arg(long, default_value = "")]
        scope: String,
        /// Opt into local model inference over extracted facts only.
        #[arg(long)]
        llm_port: Option<u16>,
        #[arg(long, requires = "llm_port", default_value = "")]
        model: String,
        /// Maximum model calls. Static output always covers the entire scope.
        #[arg(long, default_value_t = 5)]
        limit: usize,
        #[arg(long, requires = "llm_port")]
        stage: bool,
    },
    /// Extract Domain IR from docs, crates, memories, and indexed symbols.
    Build,
    /// Search eligible Domain IR nodes.
    Query {
        query: String,
        #[arg(long, default_value_t = 12)]
        limit: usize,
        #[arg(long)]
        candidates: bool,
    },
    /// Inspect one node or relation with provenance and review history.
    Inspect { id: String },
    /// Expand typed relations from one node.
    Expand {
        id: String,
        #[arg(long, default_value = "auto")]
        mode: String,
        #[arg(long)]
        candidates: bool,
    },
    /// Review a node or relation. Local only.
    Review { id: String, action: String },
}

#[derive(Subcommand)]
enum LifecycleCmd {
    /// Show lifecycle health, drift, vitality, and pending review items.
    Status {
        /// Show one confirmed memory by id.
        id: Option<i64>,
    },
    /// Flag drifted or critically stale confirmed memories for review.
    Sweep,
    /// List pending lifecycle review items.
    List,
}

#[derive(Subcommand)]
enum PatternsCmd {
    /// Detect recurring patterns and store pending candidates with evidence.
    Run,
    /// List distilled candidates and the sessions, checkpoints, and symbols that support them.
    List {
        /// Show one candidate by memory id.
        id: Option<i64>,
    },
}

#[derive(Subcommand)]
enum GraphCmd {
    #[command(flatten)]
    Evidence(graph_cli::Command),
    /// Rebuild cross-domain nodes and edges from current domain tables.
    Backfill,
    /// Walk the cross-domain graph from a typed node.
    Traverse {
        #[arg(long)]
        kind: Option<String>,
        #[arg(long)]
        key: Option<String>,
        #[arg(long)]
        stable_id: Option<String>,
        #[arg(long)]
        path: Option<String>,
        #[arg(long)]
        name: Option<String>,
        #[arg(long, default_value_t = 2)]
        depth: usize,
        #[arg(long = "node-kind")]
        node_kinds: Vec<String>,
        #[arg(long = "edge-kind")]
        edge_kinds: Vec<String>,
        #[arg(long, default_value_t = 64)]
        limit: usize,
        /// Follow persisted links into other registered projects in this database.
        #[arg(long)]
        cross_repo: bool,
    },
}

#[derive(Subcommand)]
enum CheckpointCmd {
    /// Create a native checkpoint from intent, sessions, files, commits and PRs.
    Create {
        intent: String,
        #[arg(long)]
        work_item: Option<String>,
        #[arg(long = "session")]
        sessions: Vec<String>,
        #[arg(long = "commit")]
        commits: Vec<String>,
        #[arg(long = "pr")]
        pull_requests: Vec<i64>,
        #[arg(long = "validation")]
        validations: Vec<String>,
        #[arg(long = "file")]
        files: Vec<String>,
        #[arg(long)]
        prompt: Option<String>,
        #[arg(long)]
        started: Option<i64>,
        #[arg(long)]
        ended: Option<i64>,
    },
    /// Correlate recent commits with checkpoints and imported sessions.
    Correlate {
        #[arg(long)]
        range: Option<String>,
        #[arg(long, default_value_t = 32)]
        limit: usize,
    },
    /// List native checkpoints in the bound project.
    List {
        #[arg(long, default_value_t = 20)]
        limit: usize,
    },
    /// Show one checkpoint graph.
    Show { id: String },
    /// Find checkpoints linked to a commit SHA.
    ForCommit { sha: String },
    /// Find checkpoints linked to a pull request number.
    ForPr { number: i64 },
    /// Find checkpoints that changed a symbol.
    ForSymbol { symbol: String },
    /// Confirm or reject a proposed checkpoint and its links.
    Review {
        id: String,
        #[arg(long, conflicts_with = "reject")]
        approve: bool,
        #[arg(long, conflicts_with = "approve")]
        reject: bool,
    },
    /// Import Entire checkpoints from local refs or a configured Git remote.
    ImportEntire {
        /// Fetch checkpoints from this configured Git remote before importing.
        #[arg(long, value_name = "NAME")]
        remote: Option<String>,
    },
    /// Publish the reviewed evidence for a checkpoint to a configured Git remote.
    Push {
        id: String,
        #[arg(long, value_name = "NAME")]
        remote: String,
    },
    /// Pull a published checkpoint for local review.
    Pull {
        id: String,
        #[arg(long, value_name = "NAME")]
        remote: String,
    },
    /// Print a Memora-Checkpoint trailer for opt-in commit hooks.
    Trailer { id: String },
    /// Install, inspect or run optional Git capture hooks.
    Hook {
        #[command(subcommand)]
        action: CheckpointHookCmd,
    },
    /// Export a portable evidence packet for confirmed checkpoints.
    Export {
        #[arg(long)]
        id: Option<String>,
        #[arg(long)]
        commit: Option<String>,
        #[arg(long)]
        pr: Option<String>,
        #[arg(long)]
        branch: Option<String>,
        #[arg(long, default_value_t = 20)]
        limit: usize,
        #[arg(long)]
        include_proposed: bool,
        #[arg(long, default_value = "json")]
        format: String,
        #[arg(long)]
        output: Option<PathBuf>,
    },
}

#[derive(Subcommand)]
enum CheckpointHookCmd {
    /// Install checkpoint capture hooks and optionally publish after Git pushes.
    Install {
        /// Enable checkpoint publication for pushes to this configured remote.
        #[arg(long, value_name = "NAME")]
        publish_remote: Option<String>,
    },
    /// Remove only the Memora-managed hook block.
    Uninstall,
    /// Show the resolved hooks path and installation state.
    Status,
    /// Insert a Harness-Session trailer. Never fails a commit.
    PrepareCommitMsg {
        message_file: PathBuf,
        source: Option<String>,
        commit: Option<String>,
    },
    /// Insert a Harness-Session trailer after the user message exists.
    CommitMsg { message_file: PathBuf },
    /// Correlate only the newly created HEAD commit. Never fails a commit.
    PostCommit,
    #[command(hide = true)]
    PrePush { remote: String, destination: String },
    #[command(hide = true)]
    PublishAfterPush { remote: String },
}

#[derive(Subcommand)]
enum HandoffCmd {
    /// Create a project-scoped handoff from the current session.
    Create(Box<HandoffCreate>),
    /// List handoffs in the bound project.
    List {
        #[arg(long)]
        status: Option<String>,
        #[arg(long, default_value_t = 20)]
        limit: usize,
    },
    /// Show one handoff by local id, portable id, or idempotency key.
    Show { id: String },
    /// Export a portable envelope and write the Git handoff ref.
    Export {
        id: String,
        #[arg(long)]
        out: Option<PathBuf>,
    },
    /// Import a `.memora-handoff.json` envelope.
    Import { path: PathBuf },
    /// Push a handoff Git ref to a remote.
    Push {
        id: String,
        #[arg(long, default_value = "origin")]
        remote: String,
    },
    /// Fetch handoff Git refs and import them idempotently.
    Pull {
        #[arg(long)]
        id: Option<String>,
        #[arg(long, default_value = "origin")]
        remote: String,
    },
    /// Accept a handoff and return the local resume pack.
    Accept {
        id: String,
        #[arg(long, default_value = "local")]
        actor: String,
        #[arg(long)]
        session: String,
        #[arg(long = "capability")]
        capabilities: Vec<String>,
    },
    /// Mark an accepted handoff as consumed.
    Consume {
        id: String,
        #[arg(long)]
        session: String,
    },
    /// Cancel an open or accepted handoff.
    Cancel { id: String },
    /// Assemble a local resume context pack without changing status.
    Resume {
        id: String,
        /// Land the workspace before resume: local, worktree, or bundle.
        #[arg(long)]
        on: Option<String>,
        #[arg(long)]
        name: Option<String>,
        #[arg(long)]
        branch: Option<String>,
        #[arg(long, default_value = "fail")]
        dirty: String,
        #[arg(long)]
        include_uncommitted: bool,
    },
    /// Prepare a WorkItem handoff and persist an immutable Context Pack.
    Prepare {
        #[arg(long)]
        title: String,
        #[arg(long)]
        goal: String,
        #[arg(long, default_value = "agent_switch")]
        reason: String,
        #[arg(long)]
        target: Option<String>,
        #[arg(long)]
        query: Option<String>,
        #[arg(long)]
        idempotency_key: Option<String>,
        #[arg(long, default_value = "local")]
        actor: String,
    },
    /// Show a WorkItem handoff by id.
    Get { id: String },
    /// Accept a prepared WorkItem handoff.
    Claim {
        id: String,
        #[arg(long)]
        version: i64,
        #[arg(long, default_value = "local")]
        actor: String,
    },
    /// Read a persisted Context Pack section.
    Context {
        id: String,
        #[arg(long, default_value = "all")]
        section: String,
        /// Server-issued cursor returned by a previous page.
        #[arg(long)]
        cursor: Option<String>,
        /// Maximum UTF-8 bytes to return in this page.
        #[arg(long)]
        max_bytes: Option<usize>,
    },
    /// Complete an accepted WorkItem handoff without closing the WorkItem.
    Complete {
        id: String,
        #[arg(long)]
        version: i64,
        #[arg(long, default_value = "continued")]
        outcome: String,
        #[arg(long)]
        summary: String,
        #[arg(long, default_value = "local")]
        actor: String,
    },
    /// Reject a prepared WorkItem handoff.
    Reject {
        id: String,
        #[arg(long)]
        version: i64,
        #[arg(long, default_value = "local")]
        actor: String,
    },
    /// Refresh a WorkItem handoff Context Pack.
    Refresh {
        id: String,
        #[arg(long)]
        version: i64,
        #[arg(long, default_value = "local")]
        actor: String,
    },
    /// Renew the accepted WorkItem handoff lease.
    Renew {
        id: String,
        #[arg(long)]
        version: i64,
        #[arg(long, default_value = "local")]
        actor: String,
    },
    /// Recover a WorkItem handoff after lease expiry.
    Recover {
        id: String,
        #[arg(long, default_value = "local")]
        actor: String,
    },
    /// Optional iroh P2P handoff and collaborative session commands.
    #[cfg(feature = "p2p")]
    P2p {
        #[command(subcommand)]
        action: p2p_cli::P2pCmd,
    },
}

#[derive(clap::Args)]
struct HandoffCreate {
    #[arg(long)]
    source_session_id: String,
    #[arg(long)]
    source_agent_id: String,
    #[arg(long)]
    source_runtime: Option<String>,
    #[arg(long)]
    objective: String,
    #[arg(long)]
    summary: String,
    #[arg(long = "decision")]
    decisions: Vec<String>,
    #[arg(long = "pending")]
    pending_steps: Vec<String>,
    #[arg(long = "blocker")]
    blockers: Vec<String>,
    #[arg(long = "file")]
    changed_files: Vec<String>,
    #[arg(long = "artifact")]
    artifact_refs: Vec<String>,
    #[arg(long = "allow-agent")]
    allowed_agent_ids: Vec<String>,
    #[arg(long = "require-capability")]
    required_capabilities: Vec<String>,
    #[arg(long, default_value_t = 0)]
    source_sequence: i64,
    #[arg(long)]
    source_checkpoint: Option<String>,
    #[arg(long)]
    git_branch: Option<String>,
    #[arg(long)]
    base_commit: Option<String>,
    #[arg(long)]
    head_commit: Option<String>,
    #[arg(long)]
    idempotency_key: Option<String>,
    #[arg(long)]
    expires_at: Option<i64>,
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
fn env_harness_session() -> Option<String> {
    for key in ["MEMORA_HARNESS_SESSION", "HARNESS_SESSION"] {
        if let Ok(value) = std::env::var(key) {
            let trimmed = value.trim();
            if !trimmed.is_empty() {
                return Some(trimmed.to_string());
            }
        }
    }
    None
}
fn insert_env_trailer(
    message_file: &std::path::Path,
    source: Option<&str>,
    session: &str,
) -> Result<()> {
    if memora::handoff::skip_commit_source(source)
        || memora::handoff::skip_commit_msg(std::path::Path::new("."))
        || session.trim().is_empty()
        || session.trim().eq_ignore_ascii_case("native")
    {
        return Ok(());
    }
    let original = std::fs::read_to_string(message_file)?;
    if memora::handoff::has_harness_session_trailer(&original)
        || !memora::handoff::commit_message_has_user_content(&original)
    {
        return Ok(());
    }
    let updated = memora::handoff::insert_harness_session_trailer(&original, session)?;
    if updated != original {
        std::fs::write(message_file, updated)?;
    }
    Ok(())
}
fn write_export(
    exported: memora::runtime::CheckpointExportOutput,
    destination: Option<&std::path::Path>,
) -> Result<()> {
    let body = if exported.format == "markdown" {
        exported.markdown.unwrap_or_default()
    } else {
        serde_json::to_string_pretty(&exported.packet)?
    };
    if let Some(path) = destination {
        std::fs::write(path, body)?;
    } else {
        print!("{body}");
        if !body.ends_with('\n') {
            println!();
        }
    }
    Ok(())
}

fn write_graph_artifact<T>(
    destination: Option<&Path>,
    write: impl FnOnce(&mut dyn Write) -> Result<T>,
) -> Result<T> {
    let Some(path) = destination else {
        let mut output = BufWriter::new(io::stdout().lock());
        let result = write(&mut output)?;
        output.flush()?;
        return Ok(result);
    };

    let save = || -> Result<T> {
        match std::fs::symlink_metadata(path) {
            Ok(metadata) => ensure!(
                metadata.is_file(),
                "destination must be a regular file and cannot be a symbolic link"
            ),
            Err(err) if err.kind() == io::ErrorKind::NotFound => (),
            Err(err) => return Err(err.into()),
        }
        let directory = path
            .parent()
            .filter(|parent| !parent.as_os_str().is_empty())
            .unwrap_or_else(|| Path::new("."));
        let mut file = tempfile::Builder::new()
            .prefix(".memora-export-")
            .tempfile_in(directory)?;
        let result = {
            let mut output = BufWriter::new(file.as_file_mut());
            let result = write(&mut output)?;
            output.flush()?;
            result
        };
        file.persist(path)?;
        Ok(result)
    };
    save().with_context(|| format!("write --output {}", path.display()))
}

fn snapshot_query(args: &SnapshotQueryArgs) -> Result<()> {
    let file = std::fs::File::open(&args.input)
        .with_context(|| format!("open compact snapshot {}", args.input.display()))?;
    let query = memora::code::CompactSnapshotQuery {
        symbol: args.symbol.as_deref(),
        from: args.from.as_deref(),
        relation: args.relation.as_deref(),
    };
    let result = memora::code::query_compact_snapshot(file, query)?;
    if let Some(version) = result.newer_schema {
        writeln!(
            std::io::stderr().lock(),
            "graph warning code=W_NEWER_SCHEMA_MINOR detail=artifact declares schema {version}; additive records and fields may be omitted"
        )?;
    }
    let mut output = std::io::BufWriter::new(std::io::stdout().lock());
    for record in result.records {
        serde_json::to_writer(&mut output, &record)?;
        output.write_all(b"\n")?;
    }
    output.flush()?;
    Ok(())
}

fn checkpoint_publish_worker(
    project: &Path,
    db: &Path,
    remote: &str,
    destination: &str,
) -> Result<()> {
    use std::io::{Read, Seek};
    use std::process::Stdio;

    let mut input = tempfile::tempfile()?;
    let bytes = io::copy(&mut io::stdin().lock().take(1024 * 1024 + 1), &mut input)?;
    if bytes == 0 {
        return Ok(());
    }
    ensure!(bytes <= 1024 * 1024, "Git pre-push input exceeds 1 MiB");
    input.rewind()?;

    // Detached from Git's pipes so an upload can never delay the code push.
    let hooks = memora::handoff::resolve_hooks_dir(project)?;
    let log = std::fs::OpenOptions::new()
        .create(true)
        .append(true)
        .open(hooks.join("memora-checkpoint-push.log"))?;
    std::process::Command::new(std::env::current_exe()?)
        .arg("--project")
        .arg(project)
        .arg("--db")
        .arg(db)
        .args(["checkpoint", "hook", "publish-after-push", "--", remote])
        .env("MEMORA_CHECKPOINT_PUSH_LOCATION", destination)
        .stdin(input)
        .stdout(Stdio::null())
        .stderr(log)
        .spawn()?;
    Ok(())
}

fn main() -> Result<()> {
    let args = Args::parse();
    #[cfg(target_os = "macos")]
    if matches!(
        &args.command,
        Command::Code { graph: None, .. }
            | Command::Mcp { code: true, .. }
            | Command::Mcp {
                tools: mcp::ToolOptions {
                    code_only: true,
                    ..
                },
                ..
            }
    ) {
        memora::code::TrackedTree::prepare_search_git();
    }
    #[cfg(feature = "maxscore")]
    let maxscore = args.maxscore.then(memora::code::MaxScoreCache::default);
    if let Command::Memory { action } = &args.command {
        let (options, install) = match action {
            MemoryGuideCmd::Setup(options) => (options, true),
            MemoryGuideCmd::AgentGuide(options) => (options, false),
        };
        return agent_guide::run(
            args.project.as_deref(),
            agent_guide::Product::Memory,
            options,
            install,
        );
    }
    if let Command::Code {
        graph: Some(graph), ..
    } = &args.command
    {
        match graph {
            CodeGraph::SnapshotQuery(query) => return snapshot_query(query),
            CodeGraph::Setup(options) => {
                return agent_guide::run(
                    args.project.as_deref(),
                    agent_guide::Product::Graph,
                    options,
                    true,
                );
            }
            CodeGraph::AgentGuide(options) => {
                return agent_guide::run(
                    args.project.as_deref(),
                    agent_guide::Product::Graph,
                    options,
                    false,
                );
            }
            _ => {}
        }
    }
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
    if let Command::Hook { action } = &args.command {
        let stdin = memora::runtime::read_hook_stdin();
        let project = args.project.clone().unwrap_or_else(|| PathBuf::from("."));
        if let Ok(service) = MemoraService::open(&db, project) {
            let output_hook = match action {
                HookCmd::PreEdit => service.hook_pre_edit(&stdin, now()),
                HookCmd::PostFailure => service.hook_post_failure(&stdin, now()),
            };
            if !output_hook.text.is_empty() {
                println!("{}", output_hook.text);
            }
        }
        return Ok(());
    }
    if let Command::Checkpoint {
        action:
            CheckpointCmd::Hook {
                action:
                    CheckpointHookCmd::PrepareCommitMsg {
                        message_file,
                        source,
                        ..
                    },
            },
    } = &args.command
    {
        if db.exists() {
            let project = args.project.clone().unwrap_or_else(|| PathBuf::from("."));
            if let Ok(service) = MemoraService::open(&db, project) {
                let _ =
                    service.checkpoint_prepare_commit_msg(message_file, source.as_deref(), now());
            }
        } else if let Some(session) = env_harness_session() {
            let _ = insert_env_trailer(message_file, source.as_deref(), &session);
        }
        return Ok(());
    }
    if let Command::Checkpoint {
        action:
            CheckpointCmd::Hook {
                action: CheckpointHookCmd::CommitMsg { message_file },
            },
    } = &args.command
    {
        if db.exists() {
            let project = args.project.clone().unwrap_or_else(|| PathBuf::from("."));
            if let Ok(service) = MemoraService::open(&db, project) {
                let _ = service.checkpoint_commit_msg(message_file, now());
            }
        } else if let Some(session) = env_harness_session()
            && !memora::handoff::skip_commit_msg(std::path::Path::new("."))
        {
            let _ = insert_env_trailer(message_file, None, &session);
        }
        return Ok(());
    }
    if let Command::Checkpoint {
        action: CheckpointCmd::Hook {
            action: CheckpointHookCmd::PostCommit,
        },
    } = &args.command
    {
        if db.exists() {
            let project = args.project.clone().unwrap_or_else(|| PathBuf::from("."));
            if let Ok(service) = MemoraService::open(&db, project) {
                let _ = service.checkpoint_post_commit("hook", now());
            }
        }
        return Ok(());
    }
    if let Command::Checkpoint {
        action: CheckpointCmd::Hook { action },
    } = &args.command
    {
        let project = args.project.as_deref().unwrap_or_else(|| Path::new("."));
        match action {
            CheckpointHookCmd::PrePush {
                remote,
                destination,
            } => {
                if db.is_file() {
                    checkpoint_publish_worker(project, &db, remote, destination)?;
                }
                return Ok(());
            }
            CheckpointHookCmd::PublishAfterPush { remote } => {
                use std::io::Read;
                let destination = std::env::var("MEMORA_CHECKPOINT_PUSH_LOCATION")?;
                let mut input = String::new();
                io::stdin().read_to_string(&mut input)?;
                let service = MemoraService::open(&db, project)?;
                return service.checkpoint_publish_after_push(remote, &destination, &input);
            }
            _ => {}
        }
    }
    let mut service = MemoraService::open(&db, args.project.unwrap_or_else(|| PathBuf::from(".")))?;
    let t = now();
    match args.command {
        Command::Memory { .. } => unreachable!("agent guidance runs before opening the workspace"),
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
        Command::CodeIndex {
            embed,
            optimize,
            keep_journal_mode,
        } => {
            // Match the workbench so MCP readers can use the last committed
            // snapshot throughout both index refresh and graph backfill.
            if !keep_journal_mode {
                service
                    .connection()
                    .pragma_update(None, "journal_mode", "WAL")?;
            }
            let engine = service.engine();
            #[cfg(feature = "maxscore")]
            let engine = engine.with_maxscore(maxscore.as_ref());
            let index = engine.code_index();
            let mut report = if optimize {
                index.refresh_and_optimize()?
            } else {
                index.refresh()?
            };
            if embed {
                report.embedded = index.embed()?;
            }
            service.sync_graph_after_code_index(t)?;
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
                let engine = service.engine();
                let index = engine.code_index();
                return match graph {
                    CodeGraph::Def {
                        symbol,
                        file,
                        revision,
                    } => {
                        let rules = revision.navigation_rules(service.project())?;
                        let result = match revision.head.as_deref() {
                            Some(head) => index.with_revision_path_rules(rules).def_revision(
                                head,
                                &symbol,
                                file.as_deref(),
                            )?,
                            None => service.code_def(&symbol, file.as_deref())?,
                        };
                        output(result)
                    }
                    CodeGraph::Explain {
                        symbol,
                        file,
                        revision,
                    } => {
                        let rules = revision.navigation_rules(service.project())?;
                        let result =
                            match revision.head.as_deref() {
                                Some(head) => index
                                    .with_revision_path_rules(rules)
                                    .explain_revision(head, &symbol, file.as_deref())?,
                                None => service.code_explain(&symbol, file.as_deref())?,
                            };
                        output(result)
                    }
                    CodeGraph::Neighbors {
                        symbol,
                        file,
                        relation,
                        direction,
                        depth,
                        revision,
                    } => {
                        let rules = revision.navigation_rules(service.project())?;
                        let result = match revision.head.as_deref() {
                            Some(head) => index
                                .with_revision_path_rules(rules)
                                .graph_neighbors_revision(
                                    head,
                                    &symbol,
                                    file.as_deref(),
                                    &relation,
                                    &direction,
                                    depth,
                                )?,
                            None => service.code_neighbors(
                                &symbol,
                                file.as_deref(),
                                &relation,
                                &direction,
                                depth,
                            )?,
                        };
                        output(result)
                    }
                    CodeGraph::Impact {
                        symbol,
                        file,
                        depth,
                        revision,
                    } => {
                        let rules = revision.navigation_rules(service.project())?;
                        let result =
                            match revision.head.as_deref() {
                                Some(head) => index
                                    .with_revision_path_rules(rules)
                                    .impact_revision(head, &symbol, file.as_deref(), depth)?,
                                None => service.code_impact(&symbol, file.as_deref(), depth)?,
                            };
                        output(result)
                    }
                    CodeGraph::Architecture {
                        revision,
                        resolution,
                        ambiguous_scale,
                        exclude_hubs_percentile,
                        format,
                        wiki,
                        output: destination,
                    } => {
                        let rules = revision.rules(service.project())?;
                        let report = index
                            .with_revision_path_rules(rules)
                            .architecture_revision(
                                revision.head.as_deref().unwrap_or("HEAD"),
                                memora::code::architecture::ArchitectureOptions {
                                    resolution,
                                    ambiguous_scale,
                                    exclude_hubs_percentile,
                                },
                            )?;
                        if let Some(directory) = wiki {
                            let directory = directory.join(format!(
                                "{}-{}",
                                report.revision,
                                &report.topology_hash[..16]
                            ));
                            std::fs::create_dir_all(&directory)?;
                            for (name, text) in report.wiki_pages() {
                                write_graph_artifact(Some(&directory.join(name)), |writer| {
                                    writer.write_all(text.as_bytes())?;
                                    Ok(())
                                })?;
                            }
                            eprintln!("Architecture Wiki: {}", directory.display());
                        }
                        write_graph_artifact(destination.as_deref(), |writer| {
                            match format.as_str() {
                                "markdown" => {
                                    writer.write_all(report.markdown(false).as_bytes())?
                                }
                                "summary" => {
                                    serde_json::to_writer_pretty(&mut *writer, &report.summary(20))?
                                }
                                _ => serde_json::to_writer_pretty(&mut *writer, &report)?,
                            }
                            writer.write_all(b"\n")?;
                            Ok(())
                        })
                    }
                    CodeGraph::Path {
                        from,
                        to,
                        from_file,
                        to_file,
                        relation,
                        undirected,
                        max_hops,
                        revision,
                    } => {
                        let rules = revision.rules(service.project())?;
                        output(index.with_revision_path_rules(rules).path_revision(
                            revision.head.as_deref().unwrap_or("HEAD"),
                            memora::code::architecture::PathQuery {
                                from: &from,
                                from_file: from_file.as_deref(),
                                to: &to,
                                to_file: to_file.as_deref(),
                                relation: &relation,
                                directed: !undirected,
                                max_hops,
                            },
                        )?)
                    }
                    CodeGraph::Outline { file, revision } => {
                        let rules = revision.rules(service.project())?;
                        output(
                            index.with_revision_path_rules(rules).outline_revision(
                                revision.head.as_deref().unwrap_or("HEAD"),
                                &file,
                            )?,
                        )
                    }
                    CodeGraph::Callers {
                        symbol,
                        file,
                        limit,
                        revision,
                    } => {
                        let rules = revision.rules(service.project())?;
                        output(index.with_revision_path_rules(rules).callers_revision(
                            revision.head.as_deref().unwrap_or("HEAD"),
                            &symbol,
                            file.as_deref(),
                            limit,
                        )?)
                    }
                    CodeGraph::PrOverlap { base, heads } => {
                        output(index.architecture_change_overlap(&base, &heads)?)
                    }
                    CodeGraph::Commit { rev } => output(service.code_commit(&rev)?),
                    CodeGraph::Diff { base, head } => output(service.code_diff(&base, &head)?),
                    CodeGraph::SnapshotQuery(_)
                    | CodeGraph::Setup(_)
                    | CodeGraph::AgentGuide(_) => {
                        unreachable!("standalone graph commands run before opening the workspace")
                    }
                    CodeGraph::Snapshot {
                        revision,
                        profile,
                        format,
                        output,
                    } => {
                        let profile = profile.into();
                        let index =
                            index.with_revision_path_rules(revision.rules(service.project())?);
                        let head = revision.head.as_deref();
                        let report =
                            write_graph_artifact(output.as_deref(), |writer| match format {
                                SnapshotFormat::Ndjson => {
                                    index.write_ndjson_snapshot(head, profile, writer)?;
                                    Ok(None)
                                }
                                SnapshotFormat::CompactNdjson => {
                                    index.write_compact_snapshot(head, profile, writer)?;
                                    Ok(None)
                                }
                                SnapshotFormat::Scip => {
                                    Ok(Some(index.write_scip_snapshot(head, profile, writer)?))
                                }
                            })?;
                        if let Some(report) = report {
                            eprintln!("{report}");
                        }
                        Ok(())
                    }
                    CodeGraph::Symbols {
                        file,
                        revision,
                        profile,
                        output,
                    } => {
                        let profile = profile.into();
                        let index =
                            index.with_revision_path_rules(revision.rules(service.project())?);
                        let symbols = match revision.head.as_deref() {
                            Some(head) => index.symbols_revision_ndjson_profile(
                                head,
                                file.as_deref(),
                                profile,
                            )?,
                            None => index.symbols_ndjson_profile(file.as_deref(), profile)?,
                        };
                        write_graph_artifact(output.as_deref(), |writer| {
                            Ok(writer.write_all(symbols.as_bytes())?)
                        })
                    }
                    CodeGraph::Edges {
                        from,
                        to,
                        relation,
                        revision,
                        profile,
                        output,
                    } => {
                        let profile = profile.into();
                        let index =
                            index.with_revision_path_rules(revision.rules(service.project())?);
                        let edges = match revision.head.as_deref() {
                            Some(head) => index.edges_revision_ndjson_profile(
                                head,
                                from.as_deref(),
                                to.as_deref(),
                                relation.as_deref(),
                                profile,
                            )?,
                            None => index.edges_ndjson_profile(
                                from.as_deref(),
                                to.as_deref(),
                                relation.as_deref(),
                                profile,
                            )?,
                        };
                        write_graph_artifact(output.as_deref(), |writer| {
                            Ok(writer.write_all(edges.as_bytes())?)
                        })
                    }
                    CodeGraph::Health => output(service.code_health()?),
                    CodeGraph::Capabilities => output(service.code_capabilities()),
                    CodeGraph::History { symbol } => output(service.code_history(&symbol, t)?),
                };
            }
            let query = query.context("provide a search query or a graph subcommand")?;
            let engine = service.engine();
            #[cfg(feature = "maxscore")]
            let engine = engine.with_maxscore(maxscore.as_ref());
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
        Command::Consolidate { port } => {
            let report =
                service.consolidate_with_port(port, |i, n| eprintln!("Local inference {i}/{n}"))?;
            let _ = service.lifecycle_sweep("local", t);
            output(report)
        }
        Command::Lifecycle { action } => match action {
            LifecycleCmd::Status { id } => output(service.lifecycle_status(id, t)?),
            LifecycleCmd::Sweep => output(service.lifecycle_sweep("local", t)?),
            LifecycleCmd::List => output(service.lifecycle_reviews(true)?),
        },
        Command::Reindex => service.reindex(),
        #[cfg(feature = "acp")]
        Command::Acp => memora::runtime::serve_acp(service),
        Command::Mcp {
            agent,
            session,
            code,
            tools,
        } => {
            #[cfg(feature = "maxscore")]
            let tools = mcp::ToolOptions {
                maxscore: args.maxscore,
                ..tools
            };
            mcp::serve_with_catalog(service, agent, code, session, tools)
        }
        Command::Knowledge { command } => match command {
            KnowledgeCmd::Discover {
                scope,
                llm_port,
                model,
                limit,
                stage,
            } => output(service.knowledge_discover(&scope, llm_port, &model, limit, stage, t)?),
            KnowledgeCmd::Build => output(service.knowledge_build(t)?),
            KnowledgeCmd::Query {
                query,
                limit,
                candidates,
            } => output(service.knowledge_query(&query, candidates, limit, t)?),
            KnowledgeCmd::Inspect { id } => output(service.knowledge_inspect(&id, t)?),
            KnowledgeCmd::Expand {
                id,
                mode,
                candidates,
            } => output(service.knowledge_expand(
                &id,
                memora::knowledge::QueryMode::parse(&mode)?,
                candidates,
                t,
            )?),
            KnowledgeCmd::Review { id, action } => output(service.knowledge_review(
                &id,
                memora::knowledge::ReviewAction::parse(&action)?,
                "local",
                t,
            )?),
        },
        Command::TaskContext {
            query,
            intent,
            budget,
            budget_tokens,
            sessions,
            lexical,
            sources,
            expected_head,
            review_base,
        } => {
            let request = memora::runtime::TaskRequest {
                query: &query,
                intent: &intent,
                budget: budget.unwrap_or(if budget_tokens.is_some() { 65536 } else { 8192 }),
                sessions,
                semantic: !lexical,
                workspace: "default",
            };
            let mut nav = Default::default();
            let wire = if sources.is_empty() {
                serde_json::to_string(&service.task_context_with_tokens(
                    request,
                    &mut nav,
                    t,
                    budget_tokens,
                )?)?
            } else {
                let sources = sources
                    .iter()
                    .map(|s| memora::runtime::EvidenceSource::parse(s))
                    .collect::<Result<Vec<_>>>()?;
                serde_json::to_string(&service.task_evidence(
                    request,
                    memora::runtime::TaskEvidenceOptions {
                        sources: &sources,
                        expected_head: expected_head.as_deref(),
                        review_base: review_base.as_deref(),
                    },
                    &mut nav,
                    t,
                    budget_tokens,
                )?)?
            };
            println!("{wire}");
            Ok(())
        }
        Command::ContextPack {
            query,
            mode,
            budget,
            candidates,
        } => {
            let mut request = memora::PackRequest::new(query);
            request.mode = Some(mode);
            request.budget = Some(budget);
            request.include_candidates = candidates;
            output(service.context_pack(&request, t)?)
        }
        Command::Checkpoint { action } => match action {
            CheckpointCmd::Create {
                intent,
                work_item,
                sessions,
                commits,
                pull_requests,
                validations,
                files,
                prompt,
                started,
                ended,
            } => output(service.checkpoint_create(
                memora::runtime::CheckpointCreate {
                    intent,
                    work_item_id: work_item,
                    sessions,
                    commits,
                    pull_requests,
                    validations,
                    files,
                    prompt,
                    started_at: started,
                    ended_at: ended,
                    ..Default::default()
                },
                "local",
                t,
            )?),
            CheckpointCmd::Correlate { range, limit } => {
                output(service.checkpoint_correlate(range.as_deref(), limit, "local", t)?)
            }
            CheckpointCmd::List { limit } => output(service.checkpoint_list(limit)?),
            CheckpointCmd::Show { id } => output(service.checkpoint_show(&id)?),
            CheckpointCmd::ForCommit { sha } => output(service.checkpoint_for_commit(&sha)?),
            CheckpointCmd::ForPr { number } => output(service.checkpoint_for_pr(number)?),
            CheckpointCmd::ForSymbol { symbol } => output(service.checkpoint_for_symbol(&symbol)?),
            CheckpointCmd::Review {
                id,
                approve,
                reject,
            } => {
                ensure!(approve || reject, "pass --approve or --reject");
                output(service.checkpoint_review(&id, approve, "local", t)?)
            }
            CheckpointCmd::ImportEntire { remote } => output(match remote {
                Some(remote) => service.checkpoint_import_entire_remote(&remote, "local", t)?,
                None => service.checkpoint_import_entire("local", t)?,
            }),
            CheckpointCmd::Push { id, remote } => output(service.checkpoint_push(&remote, &id)?),
            CheckpointCmd::Pull { id, remote } => {
                output(service.checkpoint_pull(&remote, &id, "local", t)?)
            }
            CheckpointCmd::Trailer { id } => {
                println!("{}", service.checkpoint_trailer(&id)?);
                Ok(())
            }
            CheckpointCmd::Hook { action } => match action {
                CheckpointHookCmd::Install { publish_remote } => {
                    let executable =
                        std::env::current_exe().unwrap_or_else(|_| PathBuf::from("memora"));
                    output(service.checkpoint_hook_install_with_publication(
                        &executable,
                        &db,
                        publish_remote.as_deref(),
                    )?)
                }
                CheckpointHookCmd::Uninstall => output(service.checkpoint_hook_uninstall()?),
                CheckpointHookCmd::Status => output(service.checkpoint_hook_status()?),
                CheckpointHookCmd::PrepareCommitMsg { .. }
                | CheckpointHookCmd::CommitMsg { .. }
                | CheckpointHookCmd::PostCommit
                | CheckpointHookCmd::PrePush { .. }
                | CheckpointHookCmd::PublishAfterPush { .. } => Ok(()),
            },
            CheckpointCmd::Export {
                id,
                commit,
                pr,
                branch,
                limit,
                include_proposed,
                format,
                output: destination,
            } => {
                let exported = service.checkpoint_export(
                    memora::runtime::CheckpointExport {
                        id,
                        commit,
                        pr,
                        branch,
                        limit,
                        include_proposed,
                        format,
                    },
                    t,
                )?;
                write_export(exported, destination.as_deref())
            }
        },
        Command::SessionConvert {
            from,
            provider,
            to,
            portable,
        } => {
            let text = std::fs::read_to_string(&from)?;
            print!(
                "{}",
                service.session_convert(
                    &text,
                    memora::portable_session::Provider::parse(&provider)?,
                    portable,
                    memora::portable_session::ExportTarget::parse(&to)?,
                )?
            );
            Ok(())
        }
        Command::Continue {
            from,
            provider,
            on,
            name,
            branch,
            dirty,
            include_uncommitted,
        } => output(service.continue_on(&memora::runtime::ContinueRequest {
            source: memora::runtime::ContinueSource::Path(from),
            provider: memora::portable_session::Provider::parse(&provider)?,
            target: memora::handoff::ContinueTarget::parse(&on)?,
            name,
            branch,
            dirty: memora::handoff::DirtyPolicy::parse(&dirty)?,
            include_uncommitted,
        })?),
        Command::Handoff { action } => match *action {
            HandoffCmd::Create(create) => {
                let HandoffCreate {
                    source_session_id,
                    source_agent_id,
                    source_runtime,
                    objective,
                    summary,
                    decisions,
                    pending_steps,
                    blockers,
                    changed_files,
                    artifact_refs,
                    allowed_agent_ids,
                    required_capabilities,
                    source_sequence,
                    source_checkpoint,
                    git_branch,
                    base_commit,
                    head_commit,
                    idempotency_key,
                    expires_at,
                } = *create;
                output(service.handoff_create(
                    memora::handoff::HandoffDraft {
                        source_session_id,
                        source_agent_id,
                        source_runtime,
                        target: memora::handoff::TargetConstraints {
                            allowed_agent_ids,
                            required_capabilities,
                        },
                        objective,
                        summary,
                        decisions,
                        pending_steps,
                        blockers,
                        changed_files,
                        artifact_refs,
                        source_sequence,
                        source_checkpoint,
                        git_branch,
                        base_commit,
                        head_commit,
                        idempotency_key,
                        expires_at,
                    },
                    t,
                )?)
            }
            HandoffCmd::List { status, limit } => {
                let status = status.as_deref().map(parse_handoff_status).transpose()?;
                output(service.handoff_list(status, limit.min(100), t)?)
            }
            HandoffCmd::Show { id } => output(service.handoff_get(&id, t)?),
            HandoffCmd::Export { id, out } => {
                output(service.handoff_export(&id, out.as_deref(), t)?)
            }
            HandoffCmd::Import { path } => output(service.handoff_import_file(&path, t)?),
            HandoffCmd::Push { id, remote } => output(service.handoff_push(&id, &remote, t)?),
            HandoffCmd::Pull { id, remote } => {
                output(service.handoff_pull(&remote, id.as_deref(), t)?)
            }
            HandoffCmd::Accept {
                id,
                actor,
                session,
                capabilities,
            } => output(service.handoff_accept(&id, &actor, &session, &capabilities, t)?),
            HandoffCmd::Consume { id, session } => {
                output(service.handoff_consume(&id, &session, t)?)
            }
            HandoffCmd::Cancel { id } => output(service.handoff_cancel(&id, t)?),
            HandoffCmd::Resume {
                id,
                on,
                name,
                branch,
                dirty,
                include_uncommitted,
            } => {
                let landing = match on {
                    Some(target) => Some(memora::handoff::LandingRequest {
                        target: memora::handoff::ContinueTarget::parse(&target)?,
                        name,
                        branch,
                        dirty: memora::handoff::DirtyPolicy::parse(&dirty)?,
                        include_uncommitted,
                    }),
                    None => None,
                };
                output(service.handoff_resume_on(&id, t, landing)?)
            }
            HandoffCmd::Prepare {
                title,
                goal,
                reason,
                target,
                query,
                idempotency_key,
                actor,
            } => output(service.work_handoff_prepare(
                &actor,
                &memora::handoff::PrepareRequest {
                    work_item: memora::handoff::WorkItemInput {
                        title: Some(title),
                        goal: Some(goal),
                        ..Default::default()
                    },
                    reason,
                    target: target.map(|agent| memora::handoff::TargetInput {
                        agent: Some(agent),
                        role: None,
                    }),
                    context_request: memora::handoff::ContextRequestInput {
                        query,
                        include_memory: true,
                        ..Default::default()
                    },
                    idempotency_key,
                    ..Default::default()
                },
                false,
                t,
            )?),
            HandoffCmd::Get { id } => output(service.work_handoff_get(&id, t)?),
            HandoffCmd::Claim { id, version, actor } => {
                output(service.work_handoff_accept(&actor, &id, version, None, t)?)
            }
            HandoffCmd::Context {
                id,
                section,
                cursor,
                max_bytes,
            } => output(service.work_handoff_context(
                &id,
                Some(&section),
                cursor.as_deref(),
                max_bytes,
                t,
            )?),
            HandoffCmd::Complete {
                id,
                version,
                outcome,
                summary,
                actor,
            } => output(service.work_handoff_complete(
                &actor,
                &id,
                version,
                &outcome,
                memora::handoff::HandoffResult {
                    summary,
                    ..Default::default()
                },
                t,
            )?),
            HandoffCmd::Reject { id, version, actor } => {
                output(service.work_handoff_reject(&actor, &id, version, None, t)?)
            }
            HandoffCmd::Refresh { id, version, actor } => {
                output(service.work_handoff_refresh(&actor, &id, version, false, t)?)
            }
            HandoffCmd::Renew { id, version, actor } => {
                output(service.work_handoff_renew(&actor, &id, version, t)?)
            }
            HandoffCmd::Recover { id, actor } => {
                output(service.work_handoff_recover(&actor, &id, t)?)
            }
            #[cfg(feature = "p2p")]
            HandoffCmd::P2p { action } => p2p_cli::run(&service, action, t),
        },
        Command::Verify => output(service.verify("local", t)?),
        Command::Patterns { action } => match action {
            PatternsCmd::Run => output(service.distill_patterns(t)?),
            PatternsCmd::List { id } => output(service.distill_candidates(id, t)?),
        },
        Command::Graph { action } => match action {
            GraphCmd::Evidence(command) => graph_cli::run(&service, command, t),
            GraphCmd::Backfill => output(service.graph_sync(t)?),
            GraphCmd::Traverse {
                kind,
                key,
                stable_id,
                path,
                name,
                depth,
                node_kinds,
                edge_kinds,
                limit,
                cross_repo,
            } => output(service.graph_traverse(
                &memora::runtime::TraverseRequest {
                    kind,
                    key,
                    stable_id,
                    path,
                    name,
                    depth: Some(depth),
                    node_kinds,
                    edge_kinds,
                    limit: Some(limit),
                    cross_repo,
                },
                t,
            )?),
        },
        Command::Anchored {
            path,
            stable_id,
            symbol,
            all,
        } => output(service.anchored(
            path.as_deref(),
            stable_id.as_deref(),
            symbol.as_deref(),
            !all,
            t,
        )?),
        Command::Locus {
            id,
            path,
            stable_id,
            symbol,
            body_hash,
            file_digest,
            signature,
        } => {
            service.bind_locus(
                id,
                &memora::CodeLocus {
                    path,
                    stable_id: stable_id.unwrap_or_default(),
                    symbol_name: symbol.unwrap_or_default(),
                    body_hash: body_hash.unwrap_or_default(),
                    file_digest: file_digest.unwrap_or_default(),
                    signature: signature.unwrap_or_default(),
                },
            )?;
            output(service.loci(id)?)
        }
        Command::Hook { .. } => Ok(()),
    }
}

fn parse_handoff_status(value: &str) -> Result<memora::handoff::HandoffStatus> {
    memora::handoff::HandoffStatus::parse(value)
}
