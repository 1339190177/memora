use anyhow::Result;
use memora_code::{CodeIndex, IndexProfile};
use rusqlite::Connection;
use serde_json::Value;
use std::{collections::BTreeSet, fs, process::Command};

#[test]
fn script_fields_target_their_declarations_in_worktree_and_commit() -> Result<()> {
    let repo = tempfile::tempdir()?;
    let root = repo.path().canonicalize()?;
    let git = |args: &[&str]| -> Result<()> {
        anyhow::ensure!(
            Command::new("git")
                .current_dir(&root)
                .args(args)
                .status()?
                .success(),
            "git {args:?} failed"
        );
        Ok(())
    };
    git(&["init", "-q"])?;

    let ts = "ledger.ts";
    let js = "ledger.js";
    fs::write(
        root.join(ts),
        r#"
export class Ledger {
  total = 0;
  pending = 0;
  static active = 0;
  #secret = 0;
  initial = seed();

  add(amount: number): number {
    return this.total + amount;
  }
  update(amount: number) {
    this.pending = amount;
    this.total += amount;
    this.#secret++;
  }
  callbacks() {
    const arrow = () => this.total;
    function unrelated() { return this.total; }
    const object = { method() { return this.total; } };
    return arrow;
  }
  assign(values: number[]) {
    [this.pending] = values;
    return (this).total;
  }
  alien(this: Counter) { return this.total; }
  static current() { return this.active; }
  static wrong() { return this.total; }
  wrong() { return this.active; }
  act() { return this.add(1); }
  actWrapped() { return (this.add)(1); }
}

export interface Counter { total: number; }

class Competing {
  static total = 2;
  total = 0;
  read() { return this.total; }
  static read() { return this.total; }
}

export function unknown(ledger: any) {
  return ledger.total;
}

function seed() { return 0; }

export function ledgerDouble(amount: number): number {
  const ledger = new Ledger();
  return ledger.add(amount) * 2;
}
"#,
    )?;
    fs::write(
        root.join(js),
        r#"
export class Ledger {
  total = 0;
  #secret = 0;
  add(amount) {
    this.#secret = amount;
    return this.total + amount;
  }
}
"#,
    )?;

    git(&["add", "."])?;
    git(&[
        "-c",
        "user.name=Field test",
        "-c",
        "user.email=field@example.com",
        "commit",
        "-qm",
        "seed",
    ])?;
    let db = Connection::open_in_memory()?;
    let index = CodeIndex::new(&db, root.to_str().unwrap());
    index.refresh()?;
    let field = |path: &str, name: &str| format!("compound-v1:{path}:field:{name}");
    let function = |path: &str, name: &str| format!("compound-v1:{path}:function:{name}");
    let ty = |path: &str, name: &str| format!("compound-v1:{path}:type:{name}");
    let total = field(ts, "Ledger::total");
    let pending = field(ts, "Ledger::pending");
    let secret = field(ts, "Ledger::#secret");
    let active = field(ts, "Ledger::active");

    for profile in [
        IndexProfile::Full,
        IndexProfile::Fast,
        IndexProfile::SyntaxOnly,
    ] {
        for snapshot in [
            index.snapshot_ndjson_profile(profile)?,
            index.snapshot_revision_ndjson_profile("HEAD", profile)?,
        ] {
            let rows = snapshot
                .lines()
                .map(serde_json::from_str::<Value>)
                .collect::<serde_json::Result<Vec<_>>>()?;
            let targets = |kind: &str, from_id: &str| {
                rows.iter()
                    .filter(|row| row["type"] == kind && row["from_id"] == from_id)
                    .filter_map(|row| row["to_id"].as_str())
                    .filter(|to_id| !to_id.starts_with("unresolved:"))
                    .collect::<BTreeSet<_>>()
            };
            let ledger = ty(ts, "Ledger");
            for (path, name, owner) in [
                (ts, "Ledger::total", ledger.clone()),
                (ts, "Ledger::pending", ledger.clone()),
                (ts, "Ledger::active", ledger.clone()),
                (ts, "Ledger::#secret", ledger.clone()),
                (js, "Ledger::total", ty(js, "Ledger")),
                (
                    ts,
                    "Counter::total",
                    format!("compound-v1:{ts}:interface:Counter"),
                ),
            ] {
                let member = field(path, name);
                assert!(
                    rows.iter().any(|row| row["id"] == member),
                    "{profile:?} {member}"
                );
                assert!(
                    targets("CONTAINS", &owner).contains(member.as_str()),
                    "{profile:?} {member}"
                );
            }
            let expected = |values: Vec<&str>| {
                if profile == IndexProfile::Full {
                    values.into_iter().map(str::to_owned).collect()
                } else {
                    BTreeSet::new()
                }
            };
            let js_total = field(js, "Ledger::total");
            let js_secret = field(js, "Ledger::#secret");
            for (kind, source, values) in [
                (
                    "READS_FIELD",
                    function(ts, "Ledger::add"),
                    vec![total.as_str()],
                ),
                (
                    "READS_FIELD",
                    function(ts, "Ledger::update"),
                    vec![total.as_str(), secret.as_str()],
                ),
                (
                    "WRITES_FIELD",
                    function(ts, "Ledger::update"),
                    vec![total.as_str(), pending.as_str(), secret.as_str()],
                ),
                (
                    "ACCESSES",
                    function(ts, "Ledger::update"),
                    vec![total.as_str(), pending.as_str(), secret.as_str()],
                ),
                (
                    "READS_FIELD",
                    function(ts, "Ledger::current"),
                    vec![active.as_str()],
                ),
                ("READS_FIELD", function(ts, "Ledger::wrong"), vec![]),
                (
                    "READS_FIELD",
                    format!("{}#2", function(ts, "Ledger::wrong")),
                    vec![],
                ),
                ("READS_FIELD", function(ts, "Ledger::callbacks"), vec![]),
                (
                    "READS_FIELD",
                    function(ts, "Ledger::callbacks::arrow"),
                    vec![total.as_str()],
                ),
                (
                    "READS_FIELD",
                    function(ts, "Ledger::callbacks::unrelated"),
                    vec![],
                ),
                (
                    "READS_FIELD",
                    function(ts, "Ledger::callbacks::method"),
                    vec![],
                ),
                ("READS_FIELD", function(ts, "Ledger::act"), vec![]),
                ("READS_FIELD", function(ts, "Ledger::actWrapped"), vec![]),
                ("READS_FIELD", function(ts, "Ledger::alien"), vec![]),
                (
                    "READS_FIELD",
                    function(ts, "Ledger::assign"),
                    vec![total.as_str()],
                ),
                (
                    "WRITES_FIELD",
                    function(ts, "Ledger::assign"),
                    vec![pending.as_str()],
                ),
                ("READS_FIELD", function(ts, "Competing::read"), vec![]),
                (
                    "READS_FIELD",
                    format!("{}#2", function(ts, "Competing::read")),
                    vec![],
                ),
                ("READS_FIELD", function(ts, "unknown"), vec![]),
                (
                    "READS_FIELD",
                    function(js, "Ledger::add"),
                    vec![js_total.as_str()],
                ),
                (
                    "WRITES_FIELD",
                    function(js, "Ledger::add"),
                    vec![js_secret.as_str()],
                ),
            ] {
                assert_eq!(
                    targets(kind, &source)
                        .into_iter()
                        .map(str::to_owned)
                        .collect::<BTreeSet<_>>(),
                    expected(values),
                    "{profile:?} {kind} {source}",
                );
            }
            if profile != IndexProfile::SyntaxOnly {
                assert!(targets("CALLS", &ledger).contains(function(ts, "seed").as_str()));
                assert!(targets("CALLS", &field(ts, "Ledger::initial")).is_empty());
                assert!(
                    targets("CONSTRUCTS", &function(ts, "ledgerDouble")).contains(ledger.as_str())
                );
            }
            if profile == IndexProfile::Full {
                assert!(
                    targets("CALLS", &function(ts, "ledgerDouble"))
                        .contains(function(ts, "Ledger::add").as_str())
                );
            }
        }
    }
    Ok(())
}
