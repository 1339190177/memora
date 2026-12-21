use anyhow::{Context, Result, bail, ensure};
use serde::{Deserialize, Serialize};
use std::{
    fs, io,
    io::Write,
    path::{Path, PathBuf},
    process::Command,
};

const GUIDE: &str = ".memora/agent-guide.md";
const ACTIVATION: &str = "<!-- memora-agent-activation: ";
const BEGIN: &str = "<!-- memora-graph:begin -->";
const END: &str = "<!-- memora-graph:end -->";

#[derive(clap::Args)]
pub(crate) struct GuideArgs {
    /// Require the documented workflow for enabled tools.
    #[arg(long, conflicts_with = "normal")]
    strict: bool,
    /// Use the standard workflow.
    #[arg(long)]
    normal: bool,
}

#[derive(Clone, Copy, Default, Deserialize, Serialize)]
#[serde(rename_all = "lowercase")]
enum Mode {
    #[default]
    Normal,
    Strict,
}

#[derive(Clone, Copy, Deserialize, Eq, Ord, PartialEq, PartialOrd, Serialize)]
#[serde(rename_all = "lowercase")]
pub(crate) enum Product {
    Graph,
    Memory,
}

#[derive(Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
struct Activation {
    schema_version: u32,
    enabled: Vec<Product>,
    #[serde(default)]
    mode: Mode,
}

fn root(explicit: Option<&Path>) -> Result<Option<PathBuf>> {
    if let Some(path) = explicit {
        let root = path
            .canonicalize()
            .with_context(|| format!("open {}", path.display()))?;
        ensure!(root.is_dir(), "project must be a directory");
        return Ok(Some(root));
    }
    let result = Command::new("git")
        .args(["rev-parse", "--show-toplevel"])
        .output()?;
    if !result.status.success() {
        return Ok(None);
    }
    let root = std::str::from_utf8(&result.stdout)?.trim_end_matches(['\r', '\n']);
    Ok(Some(Path::new(root).canonicalize()?))
}

fn metadata(content: &str) -> Result<Activation> {
    let mut records = content
        .lines()
        .filter_map(|line| line.strip_prefix(ACTIVATION));
    let record = records
        .next()
        .context("existing guide has no Memora activation record")?;
    ensure!(
        records.next().is_none(),
        "multiple Memora activation records"
    );
    let json = record
        .strip_suffix(" -->")
        .context("malformed Memora activation record")?;
    let activation: Activation = serde_json::from_str(json).context("read Memora activation")?;
    ensure!(
        activation.schema_version == 1,
        "unsupported Memora activation version"
    );
    match activation.enabled.as_slice() {
        [Product::Graph]
        | [Product::Memory]
        | [Product::Graph, Product::Memory]
        | [Product::Memory, Product::Graph] => {}
        _ => bail!("invalid Memora activation products"),
    }
    Ok(activation)
}

fn render(activation: &Activation, title: &str, installed: bool) -> Result<String> {
    let graph = activation.enabled.contains(&Product::Graph);
    let memory = activation.enabled.contains(&Product::Memory);
    let mut content = format!("# {title}\n\n");
    if installed {
        content.push_str(&format!(
            "{ACTIVATION}{} -->\n\n",
            serde_json::to_string(activation)?
        ));
    }
    if matches!(activation.mode, Mode::Strict) {
        let commands = if graph {
            "`memora --version` and `memora code capabilities`"
        } else {
            "`memora --version`"
        };
        content.push_str(&format!(
            "Before first use in a session, run {commands}.\n\n"
        ));
    }
    if memory {
        content.push_str(match activation.mode {
            Mode::Normal => "Use Memora Memory for task context, prior decisions, and evidence from earlier work. Start with a Context Pack when you need to discover that context.\n",
            Mode::Strict => "For tasks that need prior decisions, project context, or earlier evidence, start with a Memora Context Pack. Report retrieval errors or coverage gaps before using other sources for those questions.\n",
        });
        if graph {
            content.push_str("When a task needs project context and code discovery, start with the Context Pack and follow with Graph. Use the pack to select definitions and relationships to inspect.\n");
        }
        content.push_str(concat!(
            "\n```sh\n",
            "memora context-pack \"TASK\" --budget 4096\n",
            "memora recall \"QUESTION\" --budget 4096\n",
            "memora explain RECORD_ID\n",
            "```\n\n",
        ));
    }
    if graph {
        content.push_str(match activation.mode {
            Mode::Normal => "Use Memora Graph to locate definitions, trace relationships, and assess the scope of code changes. Use committed views when the question refers to a revision. Inspect the working tree when uncommitted changes matter.\n",
            Mode::Strict => "Use graph navigation for structural questions and impact analysis before changing shared code. Start with `--head HEAD` or the named revision. Use the working tree when uncommitted changes affect the answer. Report graph errors or coverage gaps before relying on focused source reads for those questions.\n",
        });
        content.push_str(concat!(
            "\n```sh\n",
            "memora code def SYMBOL --head HEAD\n",
            "memora code neighbors SYMBOL --head HEAD --relation CALLS\n",
            "memora code impact SYMBOL --head HEAD\n",
            "memora graph query \"QUESTION\" --depth 3\n",
            "memora graph path DOC.md#HEADING FILE::SYMBOL --weighted\n",
            "memora code architecture --head HEAD --format summary\n",
            "memora code path FROM TO --head HEAD\n",
            "```\n\n",
            "Use graph query and graph path for Markdown and code in the current working tree. Check source and tests for current behavior. Treat inferred graph relationships as leads to verify.\n",
        ));
    }
    Ok(content)
}

fn read_regular(path: &Path) -> Result<Option<String>> {
    match fs::symlink_metadata(path) {
        Ok(metadata) => {
            ensure!(
                metadata.is_file(),
                "{} must be a regular file",
                path.display()
            );
            fs::read_to_string(path)
                .map(Some)
                .with_context(|| format!("read {}", path.display()))
        }
        Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(None),
        Err(error) => Err(error).with_context(|| format!("inspect {}", path.display())),
    }
}

fn managed_range(content: &str) -> Result<Option<std::ops::Range<usize>>> {
    let mut offset = 0;
    let mut begin = None;
    let mut range = None;
    for line in content.split_inclusive('\n') {
        match line.trim_end_matches(['\r', '\n']) {
            BEGIN => {
                ensure!(
                    begin.is_none() && range.is_none(),
                    "multiple Memora Graph blocks"
                );
                begin = Some(offset);
            }
            END => {
                let start = begin
                    .take()
                    .context("Memora Graph block is missing its opening marker")?;
                range = Some(start..offset + line.len());
            }
            _ => {}
        }
        offset += line.len();
    }
    ensure!(
        begin.is_none(),
        "Memora Graph block is missing its closing marker"
    );
    Ok(range)
}

fn instruction(content: &str, claude: bool, title: &str) -> Result<String> {
    let range = managed_range(content)?;
    let newline = if content.contains("\r\n") {
        "\r\n"
    } else {
        "\n"
    };
    let pointer = if !claude {
        format!("Read [.memora/agent-guide.md](.memora/agent-guide.md) for the {title} workflow.")
    } else if content
        .lines()
        .any(|line| matches!(line.trim(), "@AGENTS.md" | "@./AGENTS.md"))
    {
        format!("The {title} workflow is imported through AGENTS.md.")
    } else {
        "@.memora/agent-guide.md".to_owned()
    };
    let block = format!("{BEGIN}{newline}{pointer}{newline}{END}{newline}");
    if let Some(range) = range {
        let mut updated = content.to_owned();
        updated.replace_range(range, &block);
        return Ok(updated);
    }
    let mut updated = content.to_owned();
    if !updated.is_empty() {
        if !updated.ends_with('\n') {
            updated.push_str(newline);
        }
        updated.push_str(newline);
    }
    updated.push_str(&block);
    Ok(updated)
}

fn stage(
    path: &Path,
    before: Option<&str>,
    after: &str,
) -> Result<Option<tempfile::NamedTempFile>> {
    if before == Some(after) {
        return Ok(None);
    }
    let mut file =
        tempfile::NamedTempFile::new_in(path.parent().context("missing destination directory")?)?;
    if before.is_some() {
        let metadata = fs::symlink_metadata(path)?;
        ensure!(
            metadata.is_file(),
            "{} must be a regular file",
            path.display()
        );
        file.as_file().set_permissions(metadata.permissions())?;
    }
    file.write_all(after.as_bytes())?;
    file.as_file().sync_all()?;
    Ok(Some(file))
}

pub(crate) fn run(
    project: Option<&Path>,
    product: Product,
    args: &GuideArgs,
    install: bool,
) -> Result<()> {
    let selected = root(project)?;
    let override_mode = if args.strict {
        Some(Mode::Strict)
    } else if args.normal {
        Some(Mode::Normal)
    } else {
        None
    };
    let Some(root) = selected else {
        if install {
            bail!("run setup in a Git worktree or pass --project");
        }
        let activation = Activation {
            schema_version: 1,
            enabled: vec![product],
            mode: override_mode.unwrap_or_default(),
        };
        print!(
            "{}",
            render(&activation, title(&activation.enabled), false)?
        );
        return Ok(());
    };

    let directory = root.join(".memora");
    let existing_directory = match fs::symlink_metadata(&directory) {
        Ok(metadata) => {
            ensure!(
                metadata.is_dir(),
                "{} must be a directory",
                directory.display()
            );
            true
        }
        Err(error) if error.kind() == io::ErrorKind::NotFound => false,
        Err(error) => return Err(error.into()),
    };
    let agents = root.join("AGENTS.md");
    let claude = root.join("CLAUDE.md");
    let _setup_lock = if install {
        if !existing_directory {
            for path in [&agents, &claude] {
                if let Some(source) = read_regular(path)? {
                    managed_range(&source)
                        .with_context(|| format!("inspect {}", path.display()))?;
                }
            }
            match fs::create_dir(&directory) {
                Ok(()) => {}
                Err(error) if error.kind() == io::ErrorKind::AlreadyExists => ensure!(
                    fs::symlink_metadata(&directory)?.is_dir(),
                    "{} must be a directory",
                    directory.display()
                ),
                Err(error) => {
                    return Err(error).with_context(|| format!("create {}", directory.display()));
                }
            }
        }
        Some(lock_setup(&directory)?)
    } else {
        None
    };
    let guide = root.join(GUIDE);
    let previous = read_regular(&guide)?;
    let mut activation = previous
        .as_deref()
        .map(metadata)
        .transpose()
        .with_context(|| format!("inspect {}", guide.display()))?
        .unwrap_or_else(|| Activation {
            schema_version: 1,
            enabled: vec![product],
            mode: Mode::default(),
        });
    if !activation.enabled.contains(&product) {
        activation.enabled.push(product);
    }
    activation.enabled.sort_unstable();
    if let Some(mode) = override_mode {
        activation.mode = mode;
    }
    let title = title(&activation.enabled);
    let document = render(&activation, title, true)?;
    if !install {
        print!("{document}");
        return Ok(());
    }

    let previous_agents = read_regular(&agents)?;
    let previous_claude = read_regular(&claude)?;
    let agents_content = instruction(previous_agents.as_deref().unwrap_or_default(), false, title)
        .with_context(|| format!("prepare {}", agents.display()))?;
    let claude_content = instruction(previous_claude.as_deref().unwrap_or_default(), true, title)
        .with_context(|| format!("prepare {}", claude.display()))?;
    let mut staged = Vec::new();
    for (path, before, after) in [
        (&guide, previous.as_deref(), document.as_str()),
        (&agents, previous_agents.as_deref(), agents_content.as_str()),
        (&claude, previous_claude.as_deref(), claude_content.as_str()),
    ] {
        if let Some(file) =
            stage(path, before, after).with_context(|| format!("stage {}", path.display()))?
        {
            staged.push((path, before, file));
        }
    }
    for (path, before, _) in &staged {
        ensure!(
            read_regular(path)?.as_deref() == *before,
            "{} changed during setup",
            path.display()
        );
    }
    // The guide is persisted first so every new pointer has a target.
    for (path, _, file) in staged {
        file.persist(path)
            .with_context(|| format!("write {}", path.display()))?;
    }
    println!("{}", guide.display());
    Ok(())
}

fn lock_setup(directory: &Path) -> Result<fs::File> {
    let path = directory.join("agent-guide.lock");
    match fs::symlink_metadata(&path) {
        Ok(metadata) => ensure!(
            metadata.is_file(),
            "{} must be a regular file",
            path.display()
        ),
        Err(error) if error.kind() == io::ErrorKind::NotFound => {}
        Err(error) => return Err(error).with_context(|| format!("inspect {}", path.display())),
    }
    let lock = fs::OpenOptions::new()
        .read(true)
        .write(true)
        .create(true)
        .truncate(false)
        .open(&path)
        .with_context(|| format!("open {}", path.display()))?;
    lock.lock()
        .with_context(|| format!("lock {}", path.display()))?;
    Ok(lock)
}

fn title(enabled: &[Product]) -> &'static str {
    match enabled {
        [Product::Graph] => "Memora Graph",
        [Product::Memory] => "Memora Memory",
        _ => "Memora Graph and Memory",
    }
}
