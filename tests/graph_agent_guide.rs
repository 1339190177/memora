#![cfg(feature = "cli")]

use anyhow::Result;
use std::{
    fs,
    path::Path,
    process::{Command, Output},
};

fn command(root: &Path, args: &[&str]) -> Result<Output> {
    guide_command(root, "code", args)
}

fn guide_command(root: &Path, entry: &str, args: &[&str]) -> Result<Output> {
    Ok(Command::new(env!("CARGO_BIN_EXE_memora"))
        .current_dir(root)
        .args(["--project"])
        .arg(root)
        .args(["--db", "missing/db.sqlite", entry])
        .args(args)
        .output()?)
}

#[test]
fn memory_and_graph_share_activation_in_either_setup_order() -> Result<()> {
    let mut combined = Vec::new();
    for (first, second) in [("memory", "code"), ("code", "memory")] {
        let repo = tempfile::tempdir()?;
        let root = repo.path();
        let guide = root.join(".memora/agent-guide.md");
        let setup = guide_command(root, first, &["setup", "--strict"])?;
        assert!(setup.status.success(), "{setup:?}");
        let standalone = fs::read_to_string(&guide)?;
        assert_eq!(
            standalone.contains("memora context-pack"),
            first == "memory"
        );
        assert_eq!(standalone.contains("memora code def"), first == "code");

        let preview = guide_command(root, second, &["agent-guide"])?;
        assert!(preview.status.success(), "{preview:?}");
        assert_eq!(fs::read_to_string(&guide)?, standalone);
        let setup = guide_command(root, second, &["setup"])?;
        assert!(setup.status.success(), "{setup:?}");
        assert_eq!(fs::read(&guide)?, preview.stdout);
        let installed = String::from_utf8(preview.stdout)?;
        assert!(installed.contains(r#""enabled":["graph","memory"],"mode":"strict""#));
        assert!(
            installed.find("memora context-pack").unwrap()
                < installed.find("memora code def").unwrap()
        );
        assert!(!root.join("missing").exists());

        let reset = guide_command(root, "memory", &["setup", "--normal"])?;
        assert!(reset.status.success(), "{reset:?}");
        let normal = fs::read_to_string(&guide)?;
        assert!(normal.contains(r#""enabled":["graph","memory"],"mode":"normal""#));
        assert!(installed.contains("start with the Context Pack and follow with Graph"));
        assert!(!normal.contains("start with"));
        assert!(!normal.contains("Start with"));
        assert!(!normal.contains("--budget"));
        assert!(!normal.contains("--depth"));
        assert!(normal.contains("memora context-pack") && normal.contains("memora code def"));
        assert_eq!(
            fs::read_to_string(root.join("AGENTS.md"))?
                .matches(".memora/agent-guide.md](")
                .count(),
            1
        );
        assert_eq!(
            fs::read_to_string(root.join("CLAUDE.md"))?
                .matches("@.memora/agent-guide.md")
                .count(),
            1
        );
        combined.push(installed);
    }
    assert_eq!(combined[0], combined[1]);
    Ok(())
}

#[test]
fn simultaneous_setups_keep_both_products_enabled() -> Result<()> {
    let repo = tempfile::tempdir()?;
    let root = repo.path();
    std::thread::scope(|scope| -> Result<()> {
        let graph = scope.spawn(|| guide_command(root, "code", &["setup", "--strict"]));
        let memory = scope.spawn(|| guide_command(root, "memory", &["setup"]));
        let graph = graph.join().unwrap()?;
        let memory = memory.join().unwrap()?;
        assert!(graph.status.success(), "{graph:?}");
        assert!(memory.status.success(), "{memory:?}");
        Ok(())
    })?;
    let guide = fs::read_to_string(root.join(".memora/agent-guide.md"))?;
    assert!(guide.contains(r#""enabled":["graph","memory"],"mode":"strict""#));
    Ok(())
}

#[test]
fn graph_setup_preserves_instructions_and_persists_the_selected_mode() -> Result<()> {
    let repo = tempfile::tempdir()?;
    let root = repo.path();
    let guide = root.join(".memora/agent-guide.md");
    let agents = root.join("AGENTS.md");
    let claude = root.join("CLAUDE.md");
    fs::write(&agents, "# Project\r\nMaintain this instruction.\r\n")?;
    fs::write(&claude, "@AGENTS.md\nKeep this instruction.\n")?;
    let preview = command(root, &["agent-guide", "--strict"])?;
    assert!(preview.status.success(), "{preview:?}");
    assert!(!guide.exists());

    let setup = command(root, &["setup", "--strict"])?;
    assert!(setup.status.success(), "{setup:?}");
    let installed = fs::read(&guide)?;
    assert_eq!(installed, preview.stdout);
    let agents_body = fs::read_to_string(&agents)?;
    let claude_body = fs::read_to_string(&claude)?;
    assert!(agents_body.starts_with("# Project\r\nMaintain this instruction.\r\n"));
    assert!(!agents_body.replace("\r\n", "").contains('\n'));
    assert_eq!(
        agents_body.matches("<!-- memora-graph:begin -->").count(),
        1
    );
    assert!(claude_body.starts_with("@AGENTS.md\nKeep this instruction.\n"));
    assert!(!claude_body.contains("@.memora/agent-guide.md"));

    let setup_again = command(root, &["setup"])?;
    assert!(setup_again.status.success(), "{setup_again:?}");
    assert_eq!(fs::read(&guide)?, installed);
    assert_eq!(fs::read_to_string(&agents)?, agents_body);
    assert_eq!(fs::read_to_string(&claude)?, claude_body);

    let preview_normal = command(root, &["agent-guide", "--normal"])?;
    assert!(preview_normal.status.success(), "{preview_normal:?}");
    assert_eq!(fs::read(&guide)?, installed);
    assert_ne!(preview_normal.stdout, installed);
    let setup_normal = command(root, &["setup", "--normal"])?;
    assert!(setup_normal.status.success(), "{setup_normal:?}");
    assert_eq!(fs::read(&guide)?, preview_normal.stdout);
    assert!(!root.join("missing").exists());
    Ok(())
}

#[test]
fn graph_setup_refuses_invalid_managed_files_before_writing() -> Result<()> {
    let repo = tempfile::tempdir()?;
    let root = repo.path();
    let agents = root.join("AGENTS.md");
    let claude = root.join("CLAUDE.md");
    fs::write(&agents, "Keep this.\n")?;
    fs::write(&claude, "<!-- memora-graph:begin -->\n")?;
    let result = command(root, &["setup"])?;
    assert!(!result.status.success());
    assert!(!root.join(".memora").exists());
    assert_eq!(fs::read_to_string(&agents)?, "Keep this.\n");

    fs::write(&claude, "Keep Claude instructions.\n")?;
    fs::create_dir(root.join(".memora"))?;
    fs::write(root.join(".memora/agent-guide.md"), "# Custom guide\n")?;
    let result = command(root, &["setup", "--normal"])?;
    assert!(!result.status.success());
    assert_eq!(fs::read_to_string(&agents)?, "Keep this.\n");
    assert_eq!(fs::read_to_string(&claude)?, "Keep Claude instructions.\n");
    assert_eq!(
        fs::read_to_string(root.join(".memora/agent-guide.md"))?,
        "# Custom guide\n"
    );
    Ok(())
}
