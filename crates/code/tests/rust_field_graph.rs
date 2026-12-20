use anyhow::Result;
use memora_code::{CodeIndex, IndexProfile};
use rusqlite::Connection;
use serde_json::Value;
use std::{collections::BTreeSet, fs, path::Path, process::Command};

fn git(path: &Path, args: &[&str]) -> Result<()> {
    anyhow::ensure!(
        Command::new("git")
            .args(args)
            .current_dir(path)
            .status()?
            .success(),
        "git {args:?}"
    );
    Ok(())
}

#[test]
fn rust_named_field_edges_resolve_exact_receivers_in_both_graphs() -> Result<()> {
    let checkout = tempfile::tempdir()?;
    let root = checkout.path().canonicalize()?;
    git(&root, &["init", "-q"])?;
    fs::create_dir(root.join("src"))?;
    let mut source = String::from(
        r#"
pub mod foreign;
use crate::foreign::Ledger as Imported;

pub struct Ledger {
    pub total: i32,
    pub pending: i32,
}

impl Ledger {
    pub fn add(&self, amount: i32) -> i32 { self.total + amount }
    pub fn replace(&mut self, amount: i32) { self.total = amount; }
    pub fn increment(&mut self, amount: i32) { self.total += amount; }
}

pub enum Entry {
    Credit { amount: i32 },
    Debit { amount: i32 },
}

pub fn ledger_double(amount: i32) -> i32 {
    let ledger = Ledger { total: 0, pending: 0 };
    ledger.add(amount) * 2
}
pub fn by_literal() -> i32 {
    let mut ledger = Ledger { total: 0, pending: 0 };
    ledger.total += 1;
    ledger.total
}
pub fn with_import(ledger: &mut Imported) -> i32 { ledger.total += 1; ledger.total }
pub fn with_path(ledger: &crate::foreign::Ledger) -> i32 { ledger.total }
pub fn with_module_alias(ledger: &foreign::Ledger) -> i32 { ledger.total }
pub fn with_self_path(ledger: &self::Ledger) -> i32 { ledger.total }
pub fn with_annotation(ledger: Imported) -> i32 {
    let typed: crate::foreign::Ledger = ledger;
    typed.total
}
pub fn shadowed(ledger: &Ledger, other: &Imported) -> i32 {
    let ledger = other;
    ledger.total
}
pub fn read_remote_then_shadow(ledger: &Ledger, other: &Imported) -> i32 {
    let ledger: &Imported = other;
    ledger.total
}
pub fn local_type_shadow() -> i32 {
    struct Ledger { total: i32 }
    let ledger = Ledger { total: 5 };
    ledger.total
}
pub fn method_is_not_a_field(ledger: &Ledger) -> i32 { ledger.add(1) }
"#,
    );
    let many_statements = "    let _ = 0;\n".repeat(256);
    source.push_str(&format!(
        "pub fn oversized_scope(ledger: &Ledger) -> i32 {{\n{many_statements}    ledger.total\n}}\n"
    ));
    source.push_str(&format!(
        "impl Ledger {{\n    pub fn large_method(&self) -> i32 {{\n{many_statements}    self.total\n    }}\n}}\n"
    ));
    fs::write(root.join("src/lib.rs"), source)?;
    fs::write(
        root.join("src/foreign.rs"),
        "pub struct Ledger { pub total: i32 }\n",
    )?;
    git(&root, &["add", "."])?;
    git(
        &root,
        &[
            "-c",
            "user.name=Graph tests",
            "-c",
            "user.email=graph-tests@example.com",
            "commit",
            "-qm",
            "fixture",
        ],
    )?;
    let db = Connection::open_in_memory()?;
    let index = CodeIndex::new(&db, root.to_str().unwrap());
    index.refresh()?;

    let local = "compound-v1:src/lib.rs:field:Ledger::total";
    let remote = "compound-v1:src/foreign.rs:field:Ledger::total";
    let declaration = "compound-v1:src/lib.rs:type:Ledger";
    let add = "compound-v1:src/lib.rs:function:Ledger::add";
    let credit = "compound-v1:src/lib.rs:variant:Entry::Credit";
    let amount = "compound-v1:src/lib.rs:field:Entry::Credit::amount";

    for profile in [
        IndexProfile::Full,
        IndexProfile::Fast,
        IndexProfile::SyntaxOnly,
    ] {
        for snapshot in [
            index.snapshot_ndjson_profile(profile)?,
            index.snapshot_revision_ndjson_profile("HEAD", profile)?,
        ] {
            let records = snapshot
                .lines()
                .map(serde_json::from_str::<Value>)
                .collect::<serde_json::Result<Vec<_>>>()?;
            let targets = |kind: &str, source: &str| -> BTreeSet<&str> {
                records
                    .iter()
                    .filter(|entry| entry["type"] == kind && entry["from_id"] == source)
                    .filter_map(|entry| entry["to_id"].as_str())
                    .filter(|target| !target.starts_with("unresolved:"))
                    .collect()
            };
            assert!(records.iter().any(|entry| entry["id"] == local));
            assert_eq!(
                targets("CONTAINS", declaration),
                BTreeSet::from([
                    "compound-v1:src/lib.rs:field:Ledger::pending",
                    local,
                    add,
                    "compound-v1:src/lib.rs:function:Ledger::increment",
                    "compound-v1:src/lib.rs:function:Ledger::large_method",
                    "compound-v1:src/lib.rs:function:Ledger::replace",
                ]),
                "{profile:?} Ledger members"
            );
            assert_eq!(targets("CONTAINS", credit), BTreeSet::from([amount]));
            for (function, reads, writes) in [
                ("Ledger::add", vec![local], vec![]),
                ("Ledger::replace", vec![], vec![local]),
                ("Ledger::increment", vec![local], vec![local]),
                ("by_literal", vec![local], vec![local]),
                ("with_import", vec![remote], vec![remote]),
                ("with_path", vec![remote], vec![]),
                ("with_module_alias", vec![remote], vec![]),
                ("with_self_path", vec![local], vec![]),
                ("with_annotation", vec![remote], vec![]),
                ("shadowed", vec![], vec![]),
                ("read_remote_then_shadow", vec![remote], vec![]),
                ("local_type_shadow", vec![], vec![]),
                ("method_is_not_a_field", vec![], vec![]),
                ("oversized_scope", vec![], vec![]),
                ("Ledger::large_method", vec![local], vec![]),
            ] {
                let source = format!("compound-v1:src/lib.rs:function:{function}");
                let accesses: BTreeSet<_> = reads.iter().chain(&writes).copied().collect();
                for (kind, expected) in [
                    ("READS_FIELD", reads.into_iter().collect()),
                    ("WRITES_FIELD", writes.into_iter().collect()),
                    ("ACCESSES", accesses),
                ] {
                    let expected = if profile == IndexProfile::Full {
                        expected
                    } else {
                        BTreeSet::new()
                    };
                    assert_eq!(
                        targets(kind, &source),
                        expected,
                        "{profile:?} {source} {kind}"
                    );
                }
            }
            if profile == IndexProfile::Full {
                assert_eq!(
                    targets("CALLS", "compound-v1:src/lib.rs:function:ledger_double"),
                    BTreeSet::from([add]),
                );
            }
        }
    }
    Ok(())
}
